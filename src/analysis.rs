use crate::model::{
    BlockCategory, CompactionEvent, ContextBlock, Session, Turn, format_tokens, hash_str,
};
use crate::tokenizer::estimate_turn_cost_usd;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Populate computed indices, totals, turn deltas, prefix-cache boundaries, and compaction events.
pub fn finalize_session(session: &mut Session) {
    let mut first_seen_turn: HashMap<(u64, u64), usize> = HashMap::new();
    let mut prev_hashes: Vec<u64> = Vec::new();
    let mut prev_total: usize = 0;
    // Only then does a figure of zero mean that nothing was cached.
    let reports_cache =
        (session.turns.iter()).any(|t| t.usage.as_ref().is_some_and(|u| u.cache_read_tokens > 0));

    for (t_idx, turn) in session.turns.iter_mut().enumerate() {
        let one_based = t_idx + 1;
        turn.index = one_based;

        reconcile_with_usage(turn);
        let mut total = 0usize;
        let mut has_compaction_block = false;
        for (b_idx, block) in turn.blocks.iter_mut().enumerate() {
            block.index = b_idx;
            total += block.tokens;
            // The summary stays in the window; only its arrival is a compaction.
            if block.source_group.as_deref() == Some("compaction")
                && !prev_hashes.contains(&block.content_hash)
            {
                has_compaction_block = true;
            }
            let key = (block.content_hash, hash_str(&block.label));
            let seen = *first_seen_turn.entry(key).or_insert(one_based);
            block.turn_added = seen;
        }
        turn.total_tokens = total;

        // Compute structural Longest Common Prefix (LCP) with previous turn
        let mut lcp_len = 0usize;
        if t_idx > 0 {
            let max_cmp = prev_hashes.len().min(turn.blocks.len());
            while lcp_len < max_cmp && prev_hashes[lcp_len] == turn.blocks[lcp_len].content_hash {
                lcp_len += 1;
            }
        }

        let mut structural_cache_tokens = 0usize;
        for (b_idx, block) in turn.blocks.iter_mut().enumerate() {
            if b_idx < lcp_len {
                block.cached = true;
                structural_cache_tokens += block.tokens;
            } else {
                block.cached = false;
            }
        }

        // Reconcile with explicit API cache_read_tokens if present
        let api_cache_read = turn
            .usage
            .as_ref()
            .map(|u| u.cache_read_tokens)
            .unwrap_or(0);
        let has_usage = turn.usage.as_ref().is_some_and(|u| u.input_tokens > 0);
        if api_cache_read > 0 || (reports_cache && has_usage) {
            let effective = api_cache_read.min(turn.total_tokens);
            turn.cache_prefix_tokens = effective;
            // Far less was read than stayed the same: the cache was lost, not the content.
            let lost = structural_cache_tokens.saturating_sub(effective);
            let is_lost = lost >= 5_000 && lost * 5 >= structural_cache_tokens;
            if is_lost {
                turn.blocks.iter_mut().for_each(|b| b.cached = false);
            }
            if lcp_len > 0 && !is_lost {
                turn.cache_boundary_block = Some(lcp_len - 1);
            } else {
                // Single-turn API payload with real cache_read_tokens: mark blocks up to boundary
                let mut acc = 0usize;
                let mut last_cached = None;
                for (b_idx, block) in turn.blocks.iter_mut().enumerate() {
                    if acc + block.tokens <= effective + 250 {
                        block.cached = true;
                        acc += block.tokens;
                        last_cached = Some(b_idx);
                    } else {
                        break;
                    }
                }
                turn.cache_boundary_block = last_cached;
            }
        } else if t_idx > 0 {
            turn.cache_prefix_tokens = structural_cache_tokens;
            turn.cache_boundary_block = if lcp_len > 0 { Some(lcp_len - 1) } else { None };
        } else {
            turn.cache_prefix_tokens = 0;
            turn.cache_boundary_block = None;
        }

        // Delta & compaction detection
        if t_idx > 0 {
            turn.delta_tokens = turn.total_tokens as isize - prev_total as isize;
            let dropped = prev_total.saturating_sub(turn.total_tokens);
            let drop_ratio = if prev_total > 0 {
                dropped as f64 / prev_total as f64
            } else {
                0.0
            };

            if (dropped >= 5_000 && drop_ratio >= 0.25) || (has_compaction_block && dropped > 0) {
                turn.compaction = Some(CompactionEvent {
                    tokens_before: prev_total,
                    tokens_after: turn.total_tokens,
                    tokens_freed: dropped,
                    reason: if has_compaction_block {
                        "Context compacted into summary".to_string()
                    } else {
                        format!("Context shrank by {:.0}%", drop_ratio * 100.0)
                    },
                });
            } else {
                turn.compaction = None;
            }
        } else {
            turn.delta_tokens = turn.total_tokens as isize;
            turn.compaction = None;
        }

        prev_hashes = turn.blocks.iter().map(|b| b.content_hash).collect();
        prev_total = turn.total_tokens;
    }
}

/// Transcripts do not say exactly which records were sent, so a rebuilt context can come out too
/// big. The API knows how big it was; if the blocks exceed that by a wide margin, scale them.
fn reconcile_with_usage(turn: &mut Turn) {
    let usage = turn.usage.as_ref().filter(|u| u.input_tokens > 0);
    // Blocks may include the response, and their token counts are estimates.
    let reported = usage.map(|u| u.input_tokens + u.output_tokens);
    let Some(reported) = reported.or(turn.size_hint) else {
        return;
    };
    let sum: usize = turn.blocks.iter().map(|b| b.tokens).sum();
    if sum <= reported + (reported / 5).max(2_000) {
        return;
    }
    let factor = reported as f64 / sum as f64;
    for block in &mut turn.blocks {
        block.tokens = (block.tokens as f64 * factor).round() as usize;
    }
    turn.approximate = true;
}

/// What [`Turn::approximate`] means for the figures on screen.
pub const APPROXIMATE: &str =
    "The total is what the API reported; the per-block split is estimated.";

/// Per-category token summary for a single turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryStat {
    pub category: BlockCategory,
    pub tokens: usize,
    pub block_count: usize,
    pub pct_of_used: f64,
    pub pct_of_limit: f64,
}

/// Complete budget and efficiency statistics for a turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetStats {
    pub turn_index: usize,
    pub model: String,
    pub used_tokens: usize,
    pub limit_tokens: usize,
    pub free_tokens: usize,
    pub used_pct: f64,
    pub cache_hit_tokens: usize,
    pub cache_hit_pct: f64,
    pub uncached_tokens: usize,
    pub output_tokens: usize,
    pub total_chars: usize,
    pub chars_per_token: f64,
    pub block_count: usize,
    pub estimated_cost_usd: f64,
    /// See [`Turn::approximate`].
    pub approximate: bool,
    pub categories: Vec<CategoryStat>,
}

pub fn compute_budget(session: &Session, turn: &Turn) -> BudgetStats {
    let model = turn.model.clone().unwrap_or_else(|| session.model.clone());
    let limit = session.context_limit.max(1);
    let used = turn.total_tokens;
    let free = limit.saturating_sub(used);
    let used_pct = (used as f64 / limit as f64) * 100.0;

    let mut by_cat: HashMap<BlockCategory, (usize, usize)> = HashMap::new();
    let mut total_chars = 0usize;
    for b in &turn.blocks {
        let entry = by_cat.entry(b.category).or_insert((0, 0));
        entry.0 += b.tokens;
        entry.1 += 1;
        total_chars += b.chars;
    }

    let mut categories: Vec<CategoryStat> = BlockCategory::ALL
        .iter()
        .filter_map(|&cat| {
            let (toks, count) = by_cat.get(&cat).copied().unwrap_or((0, 0));
            if count == 0 && toks == 0 {
                return None;
            }
            Some(CategoryStat {
                category: cat,
                tokens: toks,
                block_count: count,
                pct_of_used: if used > 0 {
                    (toks as f64 / used as f64) * 100.0
                } else {
                    0.0
                },
                pct_of_limit: (toks as f64 / limit as f64) * 100.0,
            })
        })
        .collect();
    categories.sort_by_key(|a| std::cmp::Reverse(a.tokens));

    let cache_hit = turn.cache_prefix_tokens.min(used);
    let cache_hit_pct = if used > 0 {
        (cache_hit as f64 / used as f64) * 100.0
    } else {
        0.0
    };
    let cache_write = turn
        .usage
        .as_ref()
        .map(|u| u.cache_write_tokens)
        .unwrap_or(0);
    let output_tokens = turn.usage.as_ref().map(|u| u.output_tokens).unwrap_or(0);
    // The blocks may include the answer, which is not part of the input.
    let sent = turn.usage.as_ref().map_or(0, |u| u.input_tokens);
    let input = if sent > 0 { sent.min(used) } else { used };
    let est_cost = estimate_turn_cost_usd(&model, input, cache_hit, cache_write, output_tokens);

    BudgetStats {
        turn_index: turn.index,
        model,
        used_tokens: used,
        limit_tokens: limit,
        free_tokens: free,
        used_pct,
        cache_hit_tokens: cache_hit,
        cache_hit_pct,
        uncached_tokens: used.saturating_sub(cache_hit),
        output_tokens,
        total_chars,
        chars_per_token: if used > 0 {
            total_chars as f64 / used as f64
        } else {
            0.0
        },
        block_count: turn.blocks.len(),
        estimated_cost_usd: est_cost,
        approximate: turn.approximate,
        categories,
    }
}

/// Apportion `total_cells` proportional waffle cells across categories + `None` (free space).
pub fn build_waffle_grid(budget: &BudgetStats, total_cells: usize) -> Vec<Option<BlockCategory>> {
    if total_cells == 0 {
        return Vec::new();
    }
    let denom = budget.limit_tokens.max(budget.used_tokens).max(1) as f64;

    // Preserve canonical BlockCategory::ALL order for visual stability
    let mut buckets: Vec<(Option<BlockCategory>, usize)> = Vec::new();
    for cat in BlockCategory::ALL {
        if let Some(stat) = budget.categories.iter().find(|c| c.category == cat)
            && stat.tokens > 0
        {
            buckets.push((Some(cat), stat.tokens));
        }
    }
    if budget.free_tokens > 0 {
        buckets.push((None, budget.free_tokens));
    }

    // Largest-remainder apportionment
    let mut alloc: Vec<(Option<BlockCategory>, usize, f64)> = buckets
        .iter()
        .map(|&(cat, toks)| {
            let exact = (toks as f64 / denom) * total_cells as f64;
            let floor = exact.floor() as usize;
            // Ensure any non-empty category gets at least 1 cell when total_cells >= 20
            let base = if toks > 0 && floor == 0 && total_cells >= 20 {
                1
            } else {
                floor
            };
            (cat, base, exact - floor as f64)
        })
        .collect();

    let mut assigned: usize = alloc.iter().map(|x| x.1).sum();

    if assigned < total_cells {
        let mut order: Vec<usize> = (0..alloc.len()).collect();
        order.sort_by(|&a, &b| alloc[b].2.total_cmp(&alloc[a].2));
        let mut idx = 0;
        while assigned < total_cells && !order.is_empty() {
            alloc[order[idx % order.len()]].1 += 1;
            assigned += 1;
            idx += 1;
        }
    } else if assigned > total_cells {
        // Trim excess from the largest bucket(s) (usually Free space)
        while assigned > total_cells {
            if let Some(pos) = alloc
                .iter()
                .enumerate()
                .filter(|(_, x)| x.1 > 1)
                .max_by_key(|(_, x)| x.1)
                .map(|(i, _)| i)
            {
                alloc[pos].1 -= 1;
                assigned -= 1;
            } else {
                break;
            }
        }
    }

    let mut cells = Vec::with_capacity(total_cells);
    for (cat, count, _) in alloc {
        for _ in 0..count {
            cells.push(cat);
        }
    }
    cells.truncate(total_cells);
    while cells.len() < total_cells {
        cells.push(None);
    }
    cells
}

/// Hierarchical `dust`/`ncdu`-style token tree node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeNode {
    pub id: String,
    pub label: String,
    pub category: Option<BlockCategory>,
    pub tokens: usize,
    pub pct_of_total: f64,
    pub block_count: usize,
    pub badge: Option<String>,
    pub block_index: Option<usize>,
    pub children: Vec<TreeNode>,
}

/// Flattened row for CLI rendering and interactive TUI tree navigation.
#[derive(Debug, Clone)]
pub struct FlatTreeRow {
    pub id: String,
    pub depth: usize,
    pub label: String,
    pub category: Option<BlockCategory>,
    pub tokens: usize,
    pub pct_of_total: f64,
    pub badge: Option<String>,
    pub block_index: Option<usize>,
    pub has_children: bool,
    pub is_expanded: bool,
    pub is_last_sibling: bool,
    pub ancestor_continues: Vec<bool>,
}

pub fn build_token_tree(session: &Session, turn: &Turn) -> TreeNode {
    let total = turn.total_tokens.max(1);

    // Count duplicate hashes & file reads in this turn
    let mut hash_counts: HashMap<u64, usize> = HashMap::new();
    let mut file_read_counts: HashMap<String, usize> = HashMap::new();
    for b in &turn.blocks {
        *hash_counts.entry(b.content_hash).or_insert(0) += 1;
        if b.category == BlockCategory::ToolResult
            && is_reading_tool(b.tool_name.as_deref())
            && let Some(ref fp) = b.file_path
        {
            *file_read_counts.entry(fp.clone()).or_insert(0) += 1;
        }
    }

    // Gather all tools actually invoked across the session for dead-schema annotation
    let called_tools = collect_called_tools(session);

    // Group blocks: category -> source_group -> Vec<&ContextBlock>
    // Ordered maps, so that the stable sorts below leave equal-sized rows in a fixed order.
    let mut by_cat: BTreeMap<BlockCategory, BTreeMap<String, Vec<&ContextBlock>>> = BTreeMap::new();
    for b in &turn.blocks {
        let grp = b
            .source_group
            .clone()
            .or_else(|| b.tool_name.clone())
            .unwrap_or_else(|| b.role.clone());
        by_cat
            .entry(b.category)
            .or_default()
            .entry(grp)
            .or_default()
            .push(b);
    }

    let mut cat_nodes: Vec<TreeNode> = Vec::new();
    for (cat, groups) in by_cat {
        let mut group_nodes: Vec<TreeNode> = Vec::new();
        let mut cat_tokens = 0usize;
        let mut cat_count = 0usize;

        for (grp_name, mut blocks) in groups {
            blocks.sort_by_key(|a| std::cmp::Reverse(a.tokens));
            let grp_tokens: usize = blocks.iter().map(|b| b.tokens).sum();
            let grp_count = blocks.len();
            cat_tokens += grp_tokens;
            cat_count += grp_count;

            // Badge for ToolDefs groups (how many tools defined vs actually used!)
            let grp_badge = if cat == BlockCategory::ToolDefs {
                let used_in_grp = blocks
                    .iter()
                    .filter(|b| {
                        b.tool_name
                            .as_ref()
                            .is_some_and(|n| called_tools.contains(n))
                    })
                    .count();
                Some(format!("{grp_count} tools, {used_in_grp} used"))
            } else if grp_count > 1 {
                Some(format!("{grp_count} items"))
            } else {
                None
            };

            let leaf_nodes: Vec<TreeNode> = blocks
                .into_iter()
                .map(|b| {
                    let mut badges = Vec::new();
                    let is_read_tool = b.tool_name.as_deref().is_none_or(|t| {
                        let tl = t.to_lowercase();
                        !tl.contains("edit")
                            && !tl.contains("write")
                            && !tl.contains("patch")
                            && !tl.contains("delete")
                            && !tl.contains("remove")
                    });
                    if b.category == BlockCategory::ToolResult
                        && is_read_tool
                        && let Some(ref fp) = b.file_path
                        && file_read_counts.get(fp).copied().unwrap_or(0) > 1
                    {
                        badges.push(format!("dup x{}", file_read_counts[fp]));
                    } else if b.tokens >= 500
                        && hash_counts.get(&b.content_hash).copied().unwrap_or(0) > 1
                    {
                        badges.push(format!("dup x{}", hash_counts[&b.content_hash]));
                    }
                    if b.category == BlockCategory::ToolDefs
                        && let Some(ref tn) = b.tool_name
                        && !called_tools.contains(tn)
                    {
                        badges.push("unused".to_string());
                    }
                    if b.is_error {
                        badges.push("error".to_string());
                    }
                    if b.cached {
                        badges.push("cached".to_string());
                    }

                    TreeNode {
                        id: format!("block:{}", b.index),
                        label: b.label.clone(),
                        category: Some(cat),
                        tokens: b.tokens,
                        pct_of_total: (b.tokens as f64 / total as f64) * 100.0,
                        block_count: 1,
                        badge: if badges.is_empty() {
                            None
                        } else {
                            Some(badges.join(", "))
                        },
                        block_index: Some(b.index),
                        children: Vec::new(),
                    }
                })
                .collect();

            // If a group has only 1 block and same name, keep clean 2-level or 3-level structure
            if leaf_nodes.len() == 1 && cat != BlockCategory::ToolDefs {
                group_nodes.push(leaf_nodes.into_iter().next().unwrap());
            } else {
                group_nodes.push(TreeNode {
                    id: format!("grp:{}:{}", cat.key(), grp_name),
                    label: grp_name,
                    category: Some(cat),
                    tokens: grp_tokens,
                    pct_of_total: (grp_tokens as f64 / total as f64) * 100.0,
                    block_count: grp_count,
                    badge: grp_badge,
                    block_index: None,
                    children: leaf_nodes,
                });
            }
        }

        group_nodes.sort_by_key(|a| std::cmp::Reverse(a.tokens));
        cat_nodes.push(TreeNode {
            id: format!("cat:{}", cat.key()),
            label: cat.label().to_string(),
            category: Some(cat),
            tokens: cat_tokens,
            pct_of_total: (cat_tokens as f64 / total as f64) * 100.0,
            block_count: cat_count,
            badge: Some(blocks_badge(cat_count)),
            block_index: None,
            children: group_nodes,
        });
    }

    cat_nodes.sort_by_key(|a| std::cmp::Reverse(a.tokens));

    TreeNode {
        id: "root".to_string(),
        label: format!("Turn {} Total Context", turn.index),
        category: None,
        tokens: turn.total_tokens,
        pct_of_total: 100.0,
        block_count: turn.blocks.len(),
        badge: Some(blocks_badge(turn.blocks.len())),
        block_index: None,
        children: cat_nodes,
    }
}

fn blocks_badge(n: usize) -> String {
    format!("{n} block{}", if n == 1 { "" } else { "s" })
}

pub fn flatten_tree(
    root: &TreeNode,
    expanded: &HashSet<String>,
    min_tokens: usize,
    max_depth: usize,
) -> Vec<FlatTreeRow> {
    let mut rows = Vec::new();
    let is_exp = expanded.contains(&root.id);
    rows.push(FlatTreeRow {
        id: root.id.clone(),
        depth: 0,
        label: root.label.clone(),
        category: root.category,
        tokens: root.tokens,
        pct_of_total: root.pct_of_total,
        badge: root.badge.clone(),
        block_index: root.block_index,
        has_children: !root.children.is_empty(),
        is_expanded: is_exp,
        is_last_sibling: true,
        ancestor_continues: Vec::new(),
    });

    if is_exp && max_depth > 0 {
        flatten_children(
            &root.children,
            1,
            expanded,
            min_tokens,
            max_depth,
            &[],
            &mut rows,
        );
    }
    rows
}

fn flatten_children(
    children: &[TreeNode],
    depth: usize,
    expanded: &HashSet<String>,
    min_tokens: usize,
    max_depth: usize,
    ancestors: &[bool],
    out: &mut Vec<FlatTreeRow>,
) {
    let visible: Vec<&TreeNode> = children
        .iter()
        .filter(|c| c.tokens >= min_tokens || !c.children.is_empty())
        .collect();
    let len = visible.len();

    for (idx, node) in visible.into_iter().enumerate() {
        let is_last = idx + 1 == len;
        let has_children = !node.children.is_empty() && depth < max_depth;
        let is_exp = has_children && expanded.contains(&node.id);

        out.push(FlatTreeRow {
            id: node.id.clone(),
            depth,
            label: node.label.clone(),
            category: node.category,
            tokens: node.tokens,
            pct_of_total: node.pct_of_total,
            badge: node.badge.clone(),
            block_index: node.block_index,
            has_children,
            is_expanded: is_exp,
            is_last_sibling: is_last,
            ancestor_continues: ancestors.to_vec(),
        });

        if is_exp {
            let mut next_anc = ancestors.to_vec();
            next_anc.push(!is_last);
            flatten_children(
                &node.children,
                depth + 1,
                expanded,
                min_tokens,
                max_depth,
                &next_anc,
                out,
            );
        }
    }
}

/// Default expansion set (root + all category nodes expanded, sub-groups collapsed if large).
pub fn default_expanded_ids(root: &TreeNode) -> HashSet<String> {
    let mut set = HashSet::new();
    set.insert(root.id.clone());
    for cat in &root.children {
        set.insert(cat.id.clone());
    }
    set
}

/// Expand every node in the tree (useful for static CLI `--depth 3`).
pub fn all_expanded_ids(root: &TreeNode) -> HashSet<String> {
    let mut set = HashSet::new();
    collect_ids(root, &mut set);
    set
}

fn collect_ids(node: &TreeNode, out: &mut HashSet<String>) {
    out.insert(node.id.clone());
    for c in &node.children {
        collect_ids(c, out);
    }
}

/// Summary row for the Turn-by-Turn Waterfall Timeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineRow {
    pub turn_index: usize,
    pub total_tokens: usize,
    pub delta_tokens: isize,
    pub cache_hit_tokens: usize,
    pub cache_hit_pct: f64,
    pub compaction: Option<CompactionEvent>,
    pub category_tokens: Vec<(BlockCategory, usize)>,
    pub top_driver: Option<String>,
    pub cache_buster: Option<String>,
    /// See [`Turn::approximate`].
    pub approximate: bool,
}

pub fn build_timeline(session: &Session) -> Vec<TimelineRow> {
    let mut rows = Vec::with_capacity(session.turns.len());
    for (i, turn) in session.turns.iter().enumerate() {
        let mut cat_map: HashMap<BlockCategory, usize> = HashMap::new();
        for b in &turn.blocks {
            *cat_map.entry(b.category).or_insert(0) += b.tokens;
        }
        let category_tokens: Vec<(BlockCategory, usize)> = BlockCategory::ALL
            .iter()
            .filter_map(|&c| cat_map.get(&c).copied().filter(|&t| t > 0).map(|t| (c, t)))
            .collect();

        // Find biggest newly added block on this turn
        let top_driver = if i > 0 && turn.compaction.is_none() {
            turn.blocks
                .iter()
                .filter(|b| b.turn_added == turn.index)
                .max_by_key(|b| b.tokens)
                .filter(|b| b.tokens >= 2_000)
                .map(|b| format!("+{} ({})", format_tokens(b.tokens), b.label))
        } else {
            None
        };

        // Detect cache-busting prefix mutation vs previous turn
        let cache_buster = if i > 0 && turn.compaction.is_none() {
            prefix_mutation(&session.turns[i - 1], turn).map(|m| {
                format!(
                    "prefix mutated at '{}' (-{} cached)",
                    m.block_label,
                    format_tokens(m.invalidated_tokens)
                )
            })
        } else {
            None
        };

        rows.push(TimelineRow {
            approximate: turn.approximate,
            turn_index: turn.index,
            total_tokens: turn.total_tokens,
            delta_tokens: turn.delta_tokens,
            cache_hit_tokens: turn.cache_prefix_tokens,
            cache_hit_pct: turn.cache_hit_ratio() * 100.0,
            compaction: turn.compaction.clone(),
            category_tokens,
            top_driver,
            cache_buster,
        });
    }
    rows
}

#[derive(Debug, Clone)]
pub struct PrefixMutation {
    pub turn_index: usize,
    pub block_index: usize,
    pub block_label: String,
    pub invalidated_tokens: usize,
}

pub fn prefix_mutation(prev: &Turn, cur: &Turn) -> Option<PrefixMutation> {
    if cur.compaction.is_some() {
        return None;
    }
    let min_len = prev.blocks.len().min(cur.blocks.len());
    let mut first_diff = 0usize;
    while first_diff < min_len
        && prev.blocks[first_diff].content_hash == cur.blocks[first_diff].content_hash
    {
        first_diff += 1;
    }

    // If divergence happened strictly *inside* the previous turn's prefix (not simply appending at end)
    if first_diff < prev.blocks.len() && first_diff < cur.blocks.len() {
        let prev_b = &prev.blocks[first_diff];
        let cur_b = &cur.blocks[first_diff];
        // Remaining tokens in prev from first_diff onward were invalidated
        let invalidated: usize = prev.blocks[first_diff..].iter().map(|b| b.tokens).sum();
        if invalidated >= 2_000 && (prev_b.category == cur_b.category || prev_b.role == cur_b.role)
        {
            return Some(PrefixMutation {
                turn_index: cur.index,
                block_index: first_diff,
                block_label: cur_b.label.clone(),
                invalidated_tokens: invalidated,
            });
        }
    }
    None
}

/// Kind of change in a Turn-to-Turn diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Added,
    Removed,
    Mutated,
    Unchanged,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffEntry {
    pub kind: DiffKind,
    pub category: BlockCategory,
    pub label: String,
    pub tokens_before: usize,
    pub tokens_after: usize,
    pub delta_tokens: isize,
    pub block_index_after: Option<usize>,
    #[serde(skip)]
    pub block_index_before: Option<usize>,
    pub cache_buster: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnDiff {
    pub from_turn: usize,
    pub to_turn: usize,
    pub tokens_before: usize,
    pub tokens_after: usize,
    pub net_delta: isize,
    pub unchanged_blocks: usize,
    pub unchanged_tokens: usize,
    pub added_tokens: usize,
    pub removed_tokens: usize,
    pub mutated_blocks: usize,
    /// Net change from blocks that are in both turns.
    pub mutated_delta: isize,
    pub entries: Vec<DiffEntry>,
}

pub fn diff_turns(from: &Turn, to: &Turn) -> TurnDiff {
    let mut diff = TurnDiff {
        from_turn: from.index,
        to_turn: to.index,
        tokens_before: from.total_tokens,
        tokens_after: to.total_tokens,
        net_delta: to.total_tokens as isize - from.total_tokens as isize,
        unchanged_blocks: 0,
        unchanged_tokens: 0,
        added_tokens: 0,
        removed_tokens: 0,
        mutated_blocks: 0,
        mutated_delta: 0,
        entries: Vec::new(),
    };
    // Blocks with the same content, which may still count differently.
    let mut same: Vec<(&ContextBlock, &ContextBlock)> = Vec::new();

    // 1. Exact matching prefix (preserved prompt cache!)
    let pairs = from.blocks.iter().zip(&to.blocks);
    same.extend(pairs.take_while(|(a, b)| a.content_hash == b.content_hash));
    let lcp = same.len();
    let (mut old, mut new) = (&from.blocks[lcp..], &to.blocks[lcp..]);

    // 2. Check if the block right after it mutated in place (same category & label)
    if let ([fb, old_rest @ ..], [tb, new_rest @ ..]) = (old, new)
        && fb.category == tb.category
        && (fb.label == tb.label || fb.source_group == tb.source_group)
    {
        let invalidated: usize = old.iter().map(|b| b.tokens).sum();
        diff.push_mutated(tb, fb.tokens, tb.tokens, invalidated >= 2_000);
        (old, new) = (old_rest, new_rest);
    }

    // 3. Multiset match remaining blocks by content_hash so shifted blocks stay Unchanged
    let mut unmatched: HashMap<u64, VecDeque<usize>> = HashMap::new();
    for (i, b) in old.iter().enumerate() {
        unmatched.entry(b.content_hash).or_default().push_back(i);
    }
    let mut removed = vec![true; old.len()];
    for b in new {
        let found = unmatched.get_mut(&b.content_hash);
        if let Some(i) = found.and_then(VecDeque::pop_front) {
            removed[i] = false;
            same.push((&old[i], b));
        } else {
            diff.added_tokens += b.tokens;
            diff.push(DiffKind::Added, b, 0, b.tokens);
        }
    }

    // Any blocks from `from` not matched in `to` were removed / compacted
    for (b, _) in old.iter().zip(removed).filter(|(_, removed)| *removed) {
        diff.removed_tokens += b.tokens;
        diff.push(DiffKind::Removed, b, b.tokens, 0);
    }

    // 4. Estimates can change while the content stays: a gap to the API's figure grows, or a
    // turn was scaled to match it.
    let (mut rescaled, mut before, mut after) = (0, 0, 0);
    for (a, b) in same {
        if a.tokens != b.tokens && b.is_inferred() {
            diff.push_mutated(b, a.tokens, b.tokens, false);
            continue;
        }
        diff.unchanged_blocks += 1;
        diff.unchanged_tokens += b.tokens;
        if a.tokens != b.tokens {
            rescaled += 1;
            before += a.tokens;
            after += b.tokens;
        }
    }
    if before != after {
        diff.mutated_delta += after as isize - before as isize;
        diff.entries.push(DiffEntry {
            kind: DiffKind::Mutated,
            category: BlockCategory::Unitemised,
            label: format!("new estimate for {rescaled} blocks with the same content"),
            tokens_before: before,
            tokens_after: after,
            delta_tokens: after as isize - before as isize,
            block_index_after: None,
            block_index_before: None,
            cache_buster: false,
        });
    }

    // Sort: Mutated first, then Added (largest first), then Removed (largest first)
    diff.entries.sort_by(|a, b| {
        let rank = |k: DiffKind| match k {
            DiffKind::Mutated => 0,
            DiffKind::Added => 1,
            DiffKind::Removed => 2,
            DiffKind::Unchanged => 3,
        };
        rank(a.kind).cmp(&rank(b.kind)).then_with(|| {
            b.tokens_after
                .max(b.tokens_before)
                .cmp(&a.tokens_after.max(a.tokens_before))
        })
    });
    diff
}

impl TurnDiff {
    fn push(&mut self, kind: DiffKind, b: &ContextBlock, before: usize, after: usize) {
        self.entries.push(DiffEntry {
            kind,
            category: b.category,
            label: b.label.clone(),
            tokens_before: before,
            tokens_after: after,
            delta_tokens: after as isize - before as isize,
            block_index_after: (kind != DiffKind::Removed).then_some(b.index),
            block_index_before: (kind == DiffKind::Removed).then_some(b.index),
            cache_buster: false,
        });
    }

    fn push_mutated(&mut self, b: &ContextBlock, before: usize, after: usize, cache_buster: bool) {
        self.push(DiffKind::Mutated, b, before, after);
        self.mutated_blocks += 1;
        self.mutated_delta += after as isize - before as isize;
        if let Some(entry) = self.entries.last_mut() {
            entry.cache_buster = cache_buster;
        }
    }
}

/// Context Linter severity level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warning => "WARN",
            Self::Info => "INFO",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LintFinding {
    pub rule: String,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub wasted_tokens: usize,
    pub recommendation: String,
    pub block_index: Option<usize>,
    /// 1-based turn that `block_index` refers to, if it is not the one examined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_turn: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LintReport {
    pub turn_index: usize,
    pub total_reclaimable_tokens: usize,
    pub findings: Vec<LintFinding>,
}

/// What [`lint_turn`] needs from the rest of the session. Collecting it walks every block of
/// every turn, so keep it around when linting several turns of one session.
pub struct LintContext {
    called_tools: HashSet<String>,
    /// In turn order.
    mutations: Vec<PrefixMutation>,
}

impl LintContext {
    pub fn of(session: &Session) -> Self {
        Self {
            called_tools: collect_called_tools(session),
            mutations: session
                .turns
                .windows(2)
                .filter_map(|pair| prefix_mutation(&pair[0], &pair[1]))
                .collect(),
        }
    }

    pub fn was_called(&self, tool: &str) -> bool {
        self.called_tools.contains(tool)
    }
}

/// Whether a tool that names a file returns its content rather than changing it.
pub fn is_reading_tool(tool: Option<&str>) -> bool {
    let changes = ["edit", "write", "patch", "delete", "remove"];
    let tool = tool.unwrap_or("").to_lowercase();
    !changes.iter().any(|c| tool.contains(c))
}

pub fn lint_session(session: &Session, turn: &Turn) -> LintReport {
    lint_turn(&LintContext::of(session), session.context_limit, turn)
}

pub fn lint_turn(context: &LintContext, context_limit: usize, turn: &Turn) -> LintReport {
    let mut findings = Vec::new();
    // What could go from each block. Findings overlap, so their figures don't add up.
    let mut freeable: HashMap<usize, usize> = HashMap::new();
    let mut can_free = |block: &ContextBlock, tokens: usize| {
        let most = freeable.entry(block.index).or_default();
        *most = tokens.max(*most);
    };
    let limit = context_limit.max(1);
    let total = turn.total_tokens.max(1);

    // 1. Context Saturation
    let used_pct = (turn.total_tokens as f64 / limit as f64) * 100.0;
    if used_pct >= 90.0 {
        findings.push(LintFinding {
            rule: "context-saturation".to_string(),
            severity: Severity::Error,
            title: format!("Context window critically full ({used_pct:.1}%)"),
            detail: format!(
                "{} / {} tokens used — risk of truncation or degraded recall.",
                format_tokens(turn.total_tokens),
                format_tokens(limit)
            ),
            wasted_tokens: 0,
            recommendation: "Trigger compaction or clear large stale tool outputs immediately."
                .to_string(),
            block_index: None,
            block_turn: None,
        });
    } else if used_pct >= 75.0 {
        findings.push(LintFinding {
            rule: "context-saturation".to_string(),
            severity: Severity::Warning,
            title: format!("Context window nearing limit ({used_pct:.1}%)"),
            detail: format!(
                "{} / {} tokens used ({} remaining).",
                format_tokens(turn.total_tokens),
                format_tokens(limit),
                format_tokens(limit.saturating_sub(turn.total_tokens))
            ),
            wasted_tokens: 0,
            recommendation:
                "Consider compacting old tool outputs before running another large command."
                    .to_string(),
            block_index: None,
            block_turn: None,
        });
    }

    // 2. Duplicate file reads or duplicate large blocks
    // (ordered maps here and below keep the findings' order reproducible)
    let mut by_file: BTreeMap<String, Vec<&ContextBlock>> = BTreeMap::new();
    let mut by_hash: BTreeMap<u64, Vec<&ContextBlock>> = BTreeMap::new();
    for b in &turn.blocks {
        let is_read_tool = b.tool_name.as_deref().is_none_or(|t| {
            let tl = t.to_lowercase();
            !tl.contains("edit")
                && !tl.contains("write")
                && !tl.contains("patch")
                && !tl.contains("delete")
                && !tl.contains("remove")
        });
        if b.category == BlockCategory::ToolResult
            && is_read_tool
            && let Some(ref fp) = b.file_path
        {
            by_file.entry(fp.clone()).or_default().push(b);
        } else if b.tokens >= 500 && !b.is_inferred() {
            by_hash.entry(b.content_hash).or_default().push(b);
        }
    }

    for (fp, list) in by_file {
        if list.len() > 1 {
            let sum: usize = list.iter().map(|b| b.tokens).sum();
            let max_one = list.iter().map(|b| b.tokens).max().unwrap_or(0);
            let wasted = sum.saturating_sub(max_one);
            let kept = list.iter().position(|b| b.tokens == max_one);
            for (_, b) in list.iter().enumerate().filter(|(i, _)| Some(*i) != kept) {
                can_free(b, b.tokens);
            }
            findings.push(LintFinding {
                rule: "duplicate-file-read".to_string(),
                severity: if wasted >= 5_000 {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                title: format!("Duplicate file read: `{fp}` ({}x)", list.len()),
                detail: format!(
                    "The window holds {} copies of it, {} in all. About {} is repeated.",
                    list.len(),
                    format_tokens(sum),
                    format_tokens(wasted)
                ),
                wasted_tokens: wasted,
                recommendation:
                    "Read only the lines that are needed, or compact once the file has changed."
                        .to_string(),
                block_index: list.last().map(|b| b.index),
                block_turn: None,
            });
        }
    }

    for (_, list) in by_hash {
        if list.len() > 1 {
            let first = list[0];
            let wasted = first.tokens * (list.len() - 1);
            list[1..].iter().for_each(|b| can_free(b, b.tokens));
            findings.push(LintFinding {
                rule: "duplicate-block".to_string(),
                severity: Severity::Warning,
                title: format!("Identical block repeated {}x: {}", list.len(), first.label),
                detail: format!(
                    "The same text is there more than once; about {} is repeated.",
                    format_tokens(wasted)
                ),
                wasted_tokens: wasted,
                recommendation: "Send it once and refer to it afterwards.".to_string(),
                block_index: list.last().map(|b| b.index),
                block_turn: None,
            });
        }
    }

    // 3. Dead / Unused Tool Schemas (grouped by MCP server / source_group)
    let called_tools = &context.called_tools;
    let mut schema_groups: BTreeMap<String, Vec<&ContextBlock>> = BTreeMap::new();
    for b in &turn.blocks {
        if b.category == BlockCategory::ToolDefs {
            let grp = b
                .source_group
                .clone()
                .unwrap_or_else(|| "tools".to_string());
            schema_groups.entry(grp).or_default().push(b);
        }
    }

    for (grp, defs) in schema_groups {
        let unused: Vec<&&ContextBlock> = defs
            .iter()
            .filter(|b| {
                b.tool_name
                    .as_ref()
                    .is_some_and(|n| !called_tools.contains(n))
            })
            .collect();
        let wasted: usize = unused.iter().map(|b| b.tokens).sum();
        if unused.len() >= 3 && wasted >= 1_500 {
            let used_cnt = defs.len() - unused.len();
            unused.iter().for_each(|b| can_free(b, b.tokens));
            findings.push(LintFinding {
                rule: "dead-tool-schemas".to_string(),
                severity: if wasted >= 8_000 {
                    Severity::Warning
                } else {
                    Severity::Info
                },
                title: format!(
                    "Unused tool schemas in `{grp}` ({}/{} never called)",
                    unused.len(),
                    defs.len()
                ),
                detail: format!(
                    "{} tools defined, {} used. The rest adds {} tokens to every request.",
                    defs.len(),
                    used_cnt,
                    format_tokens(wasted)
                ),
                wasted_tokens: wasted,
                recommendation: format!(
                    "Turn off what you don't need from `{grp}`, or load its tools on demand."
                ),
                block_index: unused.first().map(|b| b.index),
                block_turn: None,
            });
        }
    }

    // 4. Oversized single blocks (>10% of limit or >15k tokens)
    let big_threshold = (limit / 10).clamp(8_000, 15_000);
    for b in &turn.blocks {
        if b.tokens >= big_threshold
            && let Some(advice) = trimming_advice(b)
        {
            let pct = (b.tokens as f64 / total as f64) * 100.0;
            can_free(b, b.tokens.saturating_sub(2_000));
            findings.push(LintFinding {
                rule: "oversized-block".to_string(),
                severity: if b.tokens >= 25_000 {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                title: format!(
                    "Oversized block: {} ({}, {:.1}% of context)",
                    b.label,
                    format_tokens(b.tokens),
                    pct
                ),
                detail: format!(
                    "One {} block with {} characters, sent again with every request.",
                    b.category.label().to_lowercase(),
                    b.chars
                ),
                wasted_tokens: b.tokens.saturating_sub(2_000),
                recommendation: advice.to_string(),
                block_index: Some(b.index),
                block_turn: None,
            });
        }
    }

    // Not a problem to fix, but worth knowing before looking for what fills the window.
    let hidden = turn.blocks.iter();
    let hidden = hidden.filter(|b| b.category == BlockCategory::Unitemised);
    let hidden: usize = hidden.map(|b| b.tokens).sum();
    if hidden >= 8_000 && hidden * 10 >= total {
        findings.push(LintFinding {
            rule: "not-itemised".to_string(),
            severity: Severity::Info,
            title: format!(
                "{} tokens ({:.1}%) are not itemised in the transcript",
                format_tokens(hidden),
                hidden as f64 / total as f64 * 100.0
            ),
            detail: "The API counted them, but the transcript does not say what they are: attachments, reminders, encrypted reasoning and estimation error.".to_string(),
            wasted_tokens: 0,
            recommendation: "Nothing to trim here; `cviz proxy --tui` shows the real request."
                .to_string(),
            block_index: None,
            block_turn: None,
        });
    }

    // 5. Cache-Busting Prefix Mutations across turns up to this turn
    let earlier = context.mutations.iter();
    for m in earlier.take_while(|m| m.turn_index <= turn.index) {
        findings.push(LintFinding {
                rule: "cache-buster".to_string(),
                severity: Severity::Error,
                title: format!(
                    "Prompt cache busted on Turn {} at `{}`",
                    m.turn_index, m.block_label
                ),
                detail: format!(
                    "Block #{} changed between turn {} and turn {}, so {} tokens after it were processed again.",
                    m.block_index + 1,
                    m.turn_index - 1,
                    m.turn_index,
                    format_tokens(m.invalidated_tokens)
                ),
                wasted_tokens: m.invalidated_tokens,
                recommendation:
                    "Keep what changes, like times and git status, at the end of the prompt."
                        .to_string(),
                block_index: Some(m.block_index),
                block_turn: (m.turn_index != turn.index).then_some(m.turn_index),
            });
    }

    // 6. High Tool-Result Noise Ratio (>65%)
    let tool_result_tokens: usize = turn
        .blocks
        .iter()
        .filter(|b| b.category == BlockCategory::ToolResult)
        .map(|b| b.tokens)
        .sum();
    let tr_pct = (tool_result_tokens as f64 / total as f64) * 100.0;
    if tr_pct >= 65.0 && tool_result_tokens >= 10_000 {
        findings.push(LintFinding {
            rule: "tool-noise-ratio".to_string(),
            severity: Severity::Warning,
            title: format!("Tool outputs dominate context ({tr_pct:.1}%)"),
            detail: format!(
                "{} / {} tokens are raw tool results — high noise-to-reasoning ratio.",
                format_tokens(tool_result_tokens),
                format_tokens(turn.total_tokens)
            ),
            wasted_tokens: 0,
            recommendation: "Summarize or prune stale tool outputs after extracting needed facts."
                .to_string(),
            block_index: None,
            block_turn: None,
        });
    }

    // 7. Repeated Tool Error Loop
    let mut err_by_tool: BTreeMap<String, Vec<&ContextBlock>> = BTreeMap::new();
    for b in &turn.blocks {
        if b.is_error {
            let name = b.tool_name.clone().unwrap_or_else(|| b.label.clone());
            err_by_tool.entry(name).or_default().push(b);
        }
    }
    for (tool, errs) in err_by_tool {
        if errs.len() >= 2 {
            let sum: usize = errs.iter().map(|b| b.tokens).sum();
            errs.iter().for_each(|b| can_free(b, b.tokens));
            findings.push(LintFinding {
                rule: "error-retry-loop".to_string(),
                severity: Severity::Warning,
                title: format!(
                    "Repeated failed tool calls: `{tool}` ({} errors)",
                    errs.len()
                ),
                detail: format!(
                    "{} failed `{tool}` results still occupy {} tokens in context.",
                    errs.len(),
                    format_tokens(sum)
                ),
                wasted_tokens: sum,
                recommendation:
                    "Drop superseded error tracebacks once the underlying failure is resolved."
                        .to_string(),
                block_index: errs.last().map(|b| b.index),
                block_turn: None,
            });
        }
    }

    findings.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| b.wasted_tokens.cmp(&a.wasted_tokens))
            .then_with(|| a.block_index.cmp(&b.block_index))
    });

    // A lost cache cost money once; there is nothing in the window to free.
    let total_reclaimable_tokens = freeable.values().sum::<usize>().min(turn.total_tokens);

    LintReport {
        turn_index: turn.index,
        total_reclaimable_tokens,
        findings,
    }
}

/// How to make a large block smaller; `None` if the user has no way to.
fn trimming_advice(b: &ContextBlock) -> Option<&'static str> {
    if b.is_inferred() || b.source_group.as_deref() == Some("compaction") {
        return None;
    }
    Some(match b.category {
        BlockCategory::Thinking | BlockCategory::Unitemised => return None,
        BlockCategory::System => "Shorten instruction files that are loaded into every session.",
        BlockCategory::ToolDefs => "Disable the tool or defer loading it if it is rarely used.",
        BlockCategory::User => "Put long pasted text into a file and have the agent read parts.",
        BlockCategory::Assistant | BlockCategory::ToolCall => {
            "Ask for edits in smaller steps instead of whole files at once."
        }
        BlockCategory::ToolResult | BlockCategory::Attachment | BlockCategory::Other => {
            "Filter or shorten output before it gets here, and skip logs and lock files."
        }
    })
}

fn collect_called_tools(session: &Session) -> HashSet<String> {
    let mut called = HashSet::new();
    for turn in &session.turns {
        for b in &turn.blocks {
            if matches!(
                b.category,
                BlockCategory::ToolCall | BlockCategory::ToolResult
            ) && let Some(ref tn) = b.tool_name
            {
                called.insert(tn.clone());
            }
        }
    }
    called
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(category: BlockCategory, name: &str, tokens: usize) -> ContextBlock {
        ContextBlock::new(category, "user", name, name, tokens)
    }

    fn inferred(category: BlockCategory, name: &str, tokens: usize) -> ContextBlock {
        let mut b = block(category, name, tokens);
        b.source_group = Some(crate::model::INFERRED_GROUP.to_string());
        b
    }

    fn session(turns: Vec<Vec<ContextBlock>>) -> Session {
        let mut s = crate::demo::build_demo_session();
        s.context_limit = 1_000_000;
        s.turns = (1..).map(Turn::new).take(turns.len()).collect();
        for (turn, blocks) in s.turns.iter_mut().zip(turns) {
            turn.blocks = blocks;
        }
        finalize_session(&mut s);
        s
    }

    #[test]
    fn inferred_blocks_are_not_reported_as_waste() {
        let s = session(vec![vec![
            inferred(BlockCategory::System, "prompt", 45_000),
            inferred(BlockCategory::Unitemised, "gap", 120_000),
            block(BlockCategory::ToolResult, "log", 30_000),
        ]]);
        let report = lint_session(&s, &s.turns[0]);
        let oversized = |f: &&LintFinding| f.rule == "oversized-block";
        let big: Vec<_> = report.findings.iter().filter(oversized).collect();
        assert_eq!(big.len(), 1);
        assert_eq!(big[0].block_index, Some(2));
        assert_eq!(report.total_reclaimable_tokens, 28_000);
        let note = report.findings.iter().find(|f| f.rule == "not-itemised");
        let note = note.unwrap();
        assert_eq!((note.severity, note.wasted_tokens), (Severity::Info, 0));
        assert!(note.recommendation.contains("cviz proxy --tui"));
    }

    #[test]
    fn diff_entries_add_up_to_the_net_change() {
        let sum = |d: &TurnDiff| d.entries.iter().map(|e| e.delta_tokens).sum::<isize>();
        let turn = |gap, log, new: Option<usize>| {
            let mut blocks = vec![
                inferred(BlockCategory::System, "prompt", 9_000),
                inferred(BlockCategory::Unitemised, "gap", gap),
                block(BlockCategory::ToolResult, "log", log),
            ];
            blocks.extend(new.map(|n| block(BlockCategory::User, "new", n)));
            blocks
        };
        let s = session(vec![
            turn(1_000, 5_000, None),
            turn(20_000, 5_000, Some(300)),
            turn(20_000, 4_000, None),
        ]);
        let grown = diff_turns(&s.turns[0], &s.turns[1]);
        assert_eq!((grown.net_delta, sum(&grown)), (19_300, 19_300));
        let gap = &grown.entries[0];
        assert_eq!((gap.kind, gap.label.as_str()), (DiffKind::Mutated, "gap"));
        assert_eq!((gap.tokens_before, gap.tokens_after), (1_000, 20_000));
        assert!(!gap.cache_buster);
        assert_eq!((grown.unchanged_blocks, grown.mutated_delta), (2, 19_000));

        // The log is the same but counts less.
        let scaled = diff_turns(&s.turns[1], &s.turns[2]);
        assert_eq!((scaled.net_delta, sum(&scaled)), (-1_300, -1_300));
    }

    #[test]
    fn a_turn_without_usage_is_judged_by_its_neighbour() {
        let mut s = session(vec![vec![block(BlockCategory::User, "x", 900_000)]]);
        assert!(!s.turns[0].approximate);
        s.turns[0].size_hint = Some(100_000);
        finalize_session(&mut s);
        assert!(s.turns[0].approximate);
        assert_eq!(s.turns[0].total_tokens, 100_000);
    }

    /// Every `HashMap` gets its own seed, so rebuilding in one process is enough to expose
    /// iteration order leaking into the results.
    #[test]
    fn equal_sized_rows_and_findings_keep_their_order() {
        let mut turn = Turn::new(1);
        for i in 0..12 {
            for copy in 0..2 {
                for cat in [BlockCategory::ToolResult, BlockCategory::User] {
                    let content = format!("{i} {}", cat.key());
                    let mut b = ContextBlock::new(cat, "user", format!("b{i}"), content, 600);
                    b.tool_name = Some(format!("tool{i}"));
                    b.file_path = Some(format!("file{i}-{}", copy * (i % 2)));
                    b.is_error = true;
                    turn.blocks.push(b);
                }
            }
        }
        let mut session = crate::demo::build_demo_session();
        session.turns = vec![turn];
        finalize_session(&mut session);

        let snapshot = || {
            let turn = &session.turns[0];
            let root = build_token_tree(&session, turn);
            let rows: Vec<String> = flatten_tree(&root, &all_expanded_ids(&root), 0, 9)
                .into_iter()
                .map(|r| r.id)
                .collect();
            let findings: Vec<String> = lint_session(&session, turn)
                .findings
                .into_iter()
                .map(|f| f.title)
                .collect();
            (rows, findings)
        };
        let first = snapshot();
        assert!(first.0.len() > 40 && first.1.len() > 12);
        for _ in 0..10 {
            assert_eq!(snapshot(), first);
        }
    }
}
