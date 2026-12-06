use crate::model::{BlockCategory, CompactionEvent, ContextBlock, Session, Turn, format_tokens};
use crate::tokenizer::estimate_turn_cost_usd;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Populate computed indices, totals, turn deltas, prefix-cache boundaries, and compaction events.
pub fn finalize_session(session: &mut Session) {
    let mut first_seen_turn: HashMap<(u64, String), usize> = HashMap::new();
    let mut prev_hashes: Vec<u64> = Vec::new();
    let mut prev_total: usize = 0;

    for (t_idx, turn) in session.turns.iter_mut().enumerate() {
        let one_based = t_idx + 1;
        turn.index = one_based;

        let mut total = 0usize;
        let mut has_compaction_block = false;
        for (b_idx, block) in turn.blocks.iter_mut().enumerate() {
            block.index = b_idx;
            total += block.tokens;
            if block.source_group.as_deref() == Some("compaction") {
                has_compaction_block = true;
            }
            let key = (block.content_hash, block.label.clone());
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
        if api_cache_read > 0 {
            let effective = api_cache_read.min(turn.total_tokens);
            turn.cache_prefix_tokens = effective;
            if lcp_len > 0 {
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
    let est_cost = estimate_turn_cost_usd(&model, used, cache_hit, cache_write, output_tokens);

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
            *file_read_counts.entry(fp.clone()).or_insert(0) += 1;
        }
    }

    // Gather all tools actually invoked across the session for dead-schema annotation
    let called_tools = collect_called_tools(session);

    // Group blocks: category -> source_group -> Vec<&ContextBlock>
    let mut by_cat: HashMap<BlockCategory, HashMap<String, Vec<&ContextBlock>>> = HashMap::new();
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
            badge: Some(format!("{cat_count} blocks")),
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
        badge: Some(format!("{} blocks", turn.blocks.len())),
        block_index: None,
        children: cat_nodes,
    }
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
            detect_prefix_mutation(&session.turns[i - 1], turn).map(|m| {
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

fn detect_prefix_mutation(prev: &Turn, cur: &Turn) -> Option<PrefixMutation> {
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
    pub entries: Vec<DiffEntry>,
}

pub fn diff_turns(from: &Turn, to: &Turn) -> TurnDiff {
    let mut entries = Vec::new();

    // 1. Exact matching prefix (preserved prompt cache!)
    let min_len = from.blocks.len().min(to.blocks.len());
    let mut lcp = 0usize;
    while lcp < min_len && from.blocks[lcp].content_hash == to.blocks[lcp].content_hash {
        lcp += 1;
    }

    let mut unchanged_blocks = lcp;
    let mut unchanged_tokens: usize = to.blocks[..lcp].iter().map(|b| b.tokens).sum();
    let mut mutated_blocks = 0usize;
    let mut added_tokens = 0usize;
    let mut removed_tokens = 0usize;

    // 2. Check if block right at `lcp` mutated in place (same category & label)
    let mut from_start = lcp;
    let mut to_start = lcp;
    if lcp < from.blocks.len() && lcp < to.blocks.len() {
        let fb = &from.blocks[lcp];
        let tb = &to.blocks[lcp];
        if fb.category == tb.category
            && (fb.label == tb.label || fb.source_group == tb.source_group)
        {
            mutated_blocks += 1;
            let remaining_invalidated: usize = from.blocks[lcp..].iter().map(|b| b.tokens).sum();
            entries.push(DiffEntry {
                kind: DiffKind::Mutated,
                category: tb.category,
                label: tb.label.clone(),
                tokens_before: fb.tokens,
                tokens_after: tb.tokens,
                delta_tokens: tb.tokens as isize - fb.tokens as isize,
                block_index_after: Some(tb.index),
                cache_buster: remaining_invalidated >= 2_000,
            });
            from_start += 1;
            to_start += 1;
        }
    }

    // 3. Multiset match remaining blocks by content_hash so shifted blocks stay Unchanged
    let mut from_counts: HashMap<u64, usize> = HashMap::new();
    for b in &from.blocks[from_start..] {
        *from_counts.entry(b.content_hash).or_insert(0) += 1;
    }

    let mut matched_from_hashes: HashMap<u64, usize> = HashMap::new();
    for b in &to.blocks[to_start..] {
        if let Some(cnt) = from_counts.get_mut(&b.content_hash)
            && *cnt > 0
        {
            *cnt -= 1;
            *matched_from_hashes.entry(b.content_hash).or_insert(0) += 1;
            unchanged_blocks += 1;
            unchanged_tokens += b.tokens;
        } else {
            added_tokens += b.tokens;
            entries.push(DiffEntry {
                kind: DiffKind::Added,
                category: b.category,
                label: b.label.clone(),
                tokens_before: 0,
                tokens_after: b.tokens,
                delta_tokens: b.tokens as isize,
                block_index_after: Some(b.index),
                cache_buster: false,
            });
        }
    }

    // Any blocks from `from` not matched in `to` were removed / compacted
    for b in &from.blocks[from_start..] {
        if let Some(cnt) = matched_from_hashes.get_mut(&b.content_hash)
            && *cnt > 0
        {
            *cnt -= 1;
        } else {
            removed_tokens += b.tokens;
            entries.push(DiffEntry {
                kind: DiffKind::Removed,
                category: b.category,
                label: b.label.clone(),
                tokens_before: b.tokens,
                tokens_after: 0,
                delta_tokens: -(b.tokens as isize),
                block_index_after: None,
                cache_buster: false,
            });
        }
    }

    // Sort: Mutated first, then Added (largest first), then Removed (largest first)
    entries.sort_by(|a, b| {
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

    TurnDiff {
        from_turn: from.index,
        to_turn: to.index,
        tokens_before: from.total_tokens,
        tokens_after: to.total_tokens,
        net_delta: to.total_tokens as isize - from.total_tokens as isize,
        unchanged_blocks,
        unchanged_tokens,
        added_tokens,
        removed_tokens,
        mutated_blocks,
        entries,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LintReport {
    pub turn_index: usize,
    pub total_reclaimable_tokens: usize,
    pub findings: Vec<LintFinding>,
}

pub fn lint_session(session: &Session, turn: &Turn) -> LintReport {
    let mut findings = Vec::new();
    let limit = session.context_limit.max(1);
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
        });
    }

    // 2. Duplicate file reads or duplicate large blocks
    let mut by_file: HashMap<String, Vec<&ContextBlock>> = HashMap::new();
    let mut by_hash: HashMap<u64, Vec<&ContextBlock>> = HashMap::new();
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
        } else if b.tokens >= 500 {
            by_hash.entry(b.content_hash).or_default().push(b);
        }
    }

    for (fp, list) in by_file {
        if list.len() > 1 {
            let sum: usize = list.iter().map(|b| b.tokens).sum();
            let max_one = list.iter().map(|b| b.tokens).max().unwrap_or(0);
            let wasted = sum.saturating_sub(max_one);
            findings.push(LintFinding {
                rule: "duplicate-file-read".to_string(),
                severity: if wasted >= 5_000 {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                title: format!("Duplicate file read: `{fp}` ({}x)", list.len()),
                detail: format!(
                    "Same file appears {} times in tool results ({} total, ~{} redundant).",
                    list.len(),
                    format_tokens(sum),
                    format_tokens(wasted)
                ),
                wasted_tokens: wasted,
                recommendation:
                    "Deduplicate earlier read_file outputs or read targeted line ranges."
                        .to_string(),
                block_index: list.last().map(|b| b.index),
            });
        }
    }

    for (_, list) in by_hash {
        if list.len() > 1 {
            let first = list[0];
            let wasted = first.tokens * (list.len() - 1);
            findings.push(LintFinding {
                rule: "duplicate-block".to_string(),
                severity: Severity::Warning,
                title: format!("Identical block repeated {}x: {}", list.len(), first.label),
                detail: format!(
                    "Exact duplicate content (~{} wasted across repeats).",
                    format_tokens(wasted)
                ),
                wasted_tokens: wasted,
                recommendation:
                    "Collapse or reference repeated context blocks instead of resending."
                        .to_string(),
                block_index: list.last().map(|b| b.index),
            });
        }
    }

    // 3. Dead / Unused Tool Schemas (grouped by MCP server / source_group)
    let called_tools = collect_called_tools(session);
    let mut schema_groups: HashMap<String, Vec<&ContextBlock>> = HashMap::new();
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
                    "{} tools defined ({} used); {} tokens of unused schemas loaded on every turn.",
                    defs.len(),
                    used_cnt,
                    format_tokens(wasted)
                ),
                wasted_tokens: wasted,
                recommendation: format!(
                    "Disable unused `{grp}` tools or switch to lazy/deferred tool schema loading."
                ),
                block_index: unused.first().map(|b| b.index),
            });
        }
    }

    // 4. Oversized single blocks (>10% of limit or >15k tokens)
    let big_threshold = (limit / 10).clamp(8_000, 15_000);
    for b in &turn.blocks {
        if b.tokens >= big_threshold {
            let pct = (b.tokens as f64 / total as f64) * 100.0;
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
                    "Single {} block occupies {} tokens ({} chars).",
                    b.category.label(),
                    format_tokens(b.tokens),
                    b.chars
                ),
                wasted_tokens: b.tokens.saturating_sub(2_000),
                recommendation:
                    "Truncate verbose output, filter stderr/logs, or avoid loading generated lockfiles."
                        .to_string(),
                block_index: Some(b.index),
            });
        }
    }

    // 5. Cache-Busting Prefix Mutations across turns up to this turn
    for t_idx in 1..turn.index.min(session.turns.len()) {
        if let Some(m) = detect_prefix_mutation(&session.turns[t_idx - 1], &session.turns[t_idx]) {
            findings.push(LintFinding {
                rule: "cache-buster".to_string(),
                severity: Severity::Error,
                title: format!(
                    "Prompt cache busted on Turn {} at `{}`",
                    m.turn_index, m.block_label
                ),
                detail: format!(
                    "Early block #{} mutated between Turn {} and Turn {}, invalidating ~{} cached prefix tokens.",
                    m.block_index + 1,
                    m.turn_index - 1,
                    m.turn_index,
                    format_tokens(m.invalidated_tokens)
                ),
                wasted_tokens: m.invalidated_tokens,
                recommendation:
                    "Keep timestamps, git status, and dynamic metadata out of the static prefix (append them near the end of the prompt)."
                        .to_string(),
                block_index: if m.turn_index == turn.index {
                    Some(m.block_index)
                } else {
                    None
                },
            });
        }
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
        });
    }

    // 7. Repeated Tool Error Loop
    let mut err_by_tool: HashMap<String, Vec<&ContextBlock>> = HashMap::new();
    for b in &turn.blocks {
        if b.is_error {
            let name = b.tool_name.clone().unwrap_or_else(|| b.label.clone());
            err_by_tool.entry(name).or_default().push(b);
        }
    }
    for (tool, errs) in err_by_tool {
        if errs.len() >= 2 {
            let sum: usize = errs.iter().map(|b| b.tokens).sum();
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
            });
        }
    }

    findings.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| b.wasted_tokens.cmp(&a.wasted_tokens))
    });

    // Avoid double-counting overlapping reclaimable tokens by capping at total_tokens
    let raw_reclaimable: usize = findings.iter().map(|f| f.wasted_tokens).sum();
    let total_reclaimable_tokens = raw_reclaimable.min(turn.total_tokens);

    LintReport {
        turn_index: turn.index,
        total_reclaimable_tokens,
        findings,
    }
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
