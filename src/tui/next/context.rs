//! What is in the window: blocks under their categories, or in conversation order.

use crate::model::{BlockCategory, ContextBlock};
use crate::proxy_edits::ToolTarget;
use crate::tui::app::{App, InspectorFilter, Motion};
use crate::tui::derived::{InspectorView, Memo, sub_group};
use crate::tui::widgets::cat_label;
use ratatui::widgets::ListState;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

/// A category, or one of the servers that tool definitions come from.
pub type GroupKey = (BlockCategory, Option<String>);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Selected {
    /// Whatever comes first.
    #[default]
    First,
    Group(GroupKey),
    /// The one that `App::inspector_selected` names.
    Block,
}

#[derive(Default)]
pub struct Context {
    selected: Selected,
    /// How much of each group to show, where that was changed.
    shown: HashMap<GroupKey, Shown>,
    /// The selected block has the whole screen.
    pub zoomed: bool,
    pub state: ListState,
    view: Memo<ViewKey, ContextView>,
}

/// How much of a group the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Nothing,
    /// The largest few, for an overview of everything on one screen.
    Largest,
    All,
}

/// Blocks shown of a group in [`Shown::Largest`].
const LARGEST: usize = 4;

type ViewKey = (
    u64,
    usize,
    InspectorFilter,
    String,
    bool,
    bool,
    HashMap<GroupKey, Shown>,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// Index into [`ContextView::groups`].
    Group(usize),
    /// Index into the rows of the [`InspectorView`].
    Block(usize),
    /// The rest of a group that shows only its largest blocks.
    More(usize),
    /// End of the cached prefix.
    Boundary,
}

#[derive(Debug)]
pub struct Group {
    pub key: GroupKey,
    pub tokens: usize,
    pub cached: usize,
    /// For tool definitions: how many of them were called.
    pub used: Option<usize>,
    pub shown: Shown,
    /// Whether it is divided into servers, which have rows of their own.
    pub divided: bool,
    /// Its blocks among the rows of the [`InspectorView`].
    pub members: Range<usize>,
}

impl Group {
    pub fn name(&self) -> &str {
        match &self.key {
            (_, Some(server)) => server,
            (category, None) => cat_label(*category),
        }
    }
}

#[derive(Debug, Default)]
pub struct ContextView {
    pub rows: Vec<Row>,
    pub groups: Vec<Group>,
    pub blocks: Arc<InspectorView>,
    /// Remarks about blocks, like "unused", by index within the turn.
    pub remarks: HashMap<usize, String>,
}

/// A selection that means the same in another turn or version of the session.
pub struct SelectionMemory {
    selected: Selected,
    /// Position and content of the block.
    block: Option<(usize, u64)>,
    /// The same tool result, although an edit has changed what is sent.
    target: Option<ToolTarget>,
    scroll: usize,
}

impl ContextView {
    /// Block shown at a line, as an index within the turn.
    fn block_at(&self, row: usize) -> Option<usize> {
        match self.rows.get(row)? {
            Row::Block(i) => Some(self.blocks.rows[*i].block),
            _ => None,
        }
    }
}

fn push_members(rows: &mut Vec<Row>, group: usize, members: Range<usize>, shown: Shown) {
    match shown {
        Shown::Nothing => {}
        Shown::Largest => {
            rows.extend(members.take(LARGEST).map(Row::Block));
            rows.push(Row::More(group));
        }
        Shown::All => rows.extend(members.map(Row::Block)),
    }
}

/// There is always a block for what a transcript lacks, even if that is nothing.
fn is_nothing(block: &ContextBlock) -> bool {
    block.category == BlockCategory::Unitemised && block.tokens == 0
}

impl App {
    pub(super) fn context_view(&self) -> Arc<ContextView> {
        let blocks = self.inspector_view();
        let key = (
            self.session_rev(),
            self.active_turn_idx,
            self.inspector_filter,
            self.inspector_search.text().to_string(),
            self.inspector_sort_by_size,
            self.inspector_grouped,
            self.next.context.shown.clone(),
        );
        let view = &self.next.context.view;
        view.get(key, || self.build_context(blocks))
    }

    fn build_context(&self, blocks: Arc<InspectorView>) -> ContextView {
        let Some(turn) = self.current_turn() else {
            return ContextView::default();
        };
        let mut view = ContextView {
            remarks: self.remarks(),
            ..ContextView::default()
        };
        if !self.inspector_grouped {
            for i in 0..blocks.rows.len() {
                if blocks.boundary == Some(i) {
                    view.rows.push(Row::Boundary);
                }
                if !is_nothing(&turn.blocks[blocks.rows[i].block]) {
                    view.rows.push(Row::Block(i));
                }
            }
            view.blocks = blocks;
            return view;
        }

        let searching = !self.search_query().is_empty();
        let block = |i: usize| &turn.blocks[blocks.rows[i].block];
        let group = |key: GroupKey, members: Range<usize>, divided: bool| {
            let is_used = |i: &usize| {
                let remark = view.remarks.get(&block(*i).index);
                !remark.is_some_and(|r| r.contains("unused"))
            };
            Group {
                tokens: members.clone().map(|i| block(i).tokens).sum(),
                cached: (members.clone().map(block))
                    .filter(|b| b.cached)
                    .map(|b| b.tokens)
                    .sum(),
                used: (key.0 == BlockCategory::ToolDefs)
                    .then(|| members.clone().filter(is_used).count()),
                shown: if searching {
                    Shown::All
                } else {
                    self.shown(&key, divided, members.len())
                },
                divided,
                key,
                members,
            }
        };
        // Members of a group are next to each other already.
        let runs = |range: Range<usize>, same: &dyn Fn(usize, usize) -> bool| {
            let mut runs: Vec<Range<usize>> = Vec::new();
            for i in range {
                match runs.last_mut() {
                    Some(run) if same(run.start, i) => run.end = i + 1,
                    _ => runs.push(i..i + 1),
                }
            }
            runs
        };
        let mut rows = Vec::new();
        let mut groups = Vec::new();
        let same_category = |a, b| block(a).category == block(b).category;
        for members in runs(0..blocks.rows.len(), &same_category) {
            if members.clone().all(|i| is_nothing(block(i))) {
                continue;
            }
            let servers = runs(members.clone(), &|a, b| {
                sub_group(block(a)) == sub_group(block(b))
            });
            let divided = servers.len() > 1;
            let key = (block(members.start).category, None);
            let category = group(key, members.clone(), divided);
            let shown = category.shown;
            let index = groups.len();
            rows.push(Row::Group(index));
            groups.push(category);
            if shown == Shown::Nothing {
                continue;
            }
            if !divided {
                push_members(&mut rows, index, members, shown);
                continue;
            }
            for members in servers {
                let first = block(members.start);
                let key = (first.category, sub_group(first).map(String::from));
                let server = group(key, members.clone(), false);
                rows.push(Row::Group(groups.len()));
                push_members(&mut rows, groups.len(), members, server.shown);
                groups.push(server);
            }
        }
        view.rows = rows;
        view.groups = groups;
        view.blocks = blocks;
        view
    }

    /// Unless told otherwise, categories show their largest blocks and servers only their sum.
    fn shown(&self, key: &GroupKey, divided: bool, members: usize) -> Shown {
        let set = self.next.context.shown.get(key).copied();
        match set.unwrap_or(match key.1 {
            Some(_) => Shown::Nothing,
            None => Shown::Largest,
        }) {
            // A line saying that there is one more takes as much room as that one.
            Shown::Largest if divided || members <= LARGEST + 1 => Shown::All,
            // Out of order the first ones are not the largest.
            Shown::Largest if !self.inspector_sort_by_size => Shown::All,
            shown => shown,
        }
    }

    /// What the token tree has to say about single blocks. That they are cached is shown apart.
    fn remarks(&self) -> HashMap<usize, String> {
        let Some(root) = self.tree_root() else {
            return HashMap::new();
        };
        let mut remarks = HashMap::new();
        let mut nodes = vec![&*root];
        while let Some(node) = nodes.pop() {
            nodes.extend(&node.children);
            if let (Some(block), Some(badge)) = (node.block_index, &node.badge) {
                let parts: Vec<&str> = badge.split(", ").filter(|p| *p != "cached").collect();
                if !parts.is_empty() {
                    remarks.insert(block, parts.join(", "));
                }
            }
        }
        remarks
    }

    // ── Selection ────────────────────────────────────────────────────────────

    /// Line of the selection. A block inside a folded group is represented by its header.
    pub(super) fn context_row(&self) -> usize {
        let view = self.context_view();
        let find = |wanted: Row| view.rows.iter().position(|r| *r == wanted);
        let row = match &self.next.context.selected {
            Selected::First => None,
            Selected::Group(key) => view
                .groups
                .iter()
                .position(|g| g.key == *key)
                .and_then(|g| find(Row::Group(g))),
            Selected::Block => {
                let last = view.blocks.rows.len().saturating_sub(1);
                let block = self.inspector_selected.min(last);
                find(Row::Block(block)).or_else(|| {
                    // The innermost group comes last.
                    let holds = |g: &usize| view.groups[*g].members.contains(&block);
                    let group = (0..view.groups.len()).rev().find(holds)?;
                    find(Row::More(group)).or_else(|| find(Row::Group(group)))
                })
            }
        };
        row.unwrap_or(0)
    }

    /// The selected block, unless a group is selected.
    pub(in crate::tui) fn context_block(&self) -> Option<usize> {
        self.context_view().block_at(self.context_row())
    }

    pub(super) fn context_zoomed(&self) -> bool {
        self.next.tab == super::Tab::Context
            && self.next.context.zoomed
            && self.context_block().is_some()
    }

    pub(super) fn select_context_row(&mut self, row: usize) {
        let view = self.context_view();
        match view.rows.get(row) {
            Some(Row::More(g)) => {
                // Stands for the first block it hides.
                self.next.context.selected = Selected::Block;
                self.select_inspector_row(view.groups[*g].members.start + LARGEST);
            }
            Some(Row::Group(g)) => {
                self.next.context.selected = Selected::Group(view.groups[*g].key.clone());
            }
            Some(Row::Block(i)) => {
                self.next.context.selected = Selected::Block;
                self.select_inspector_row(*i);
            }
            Some(Row::Boundary) | None => {}
        }
    }

    pub(super) fn move_block(&mut self, motion: Motion) {
        let view = self.context_view();
        let page = self.hit_map.next.list.map_or(1, |r| r.height as usize);
        let at = self.context_row();
        let zoomed = self.context_zoomed();
        // There is nothing but blocks to see one at a time.
        let selectable = |i: usize| match view.rows[i] {
            Row::Block(_) => true,
            Row::Group(_) | Row::More(_) => !zoomed,
            Row::Boundary => false,
        };
        let row = super::step(motion, at, page, view.rows.len(), selectable);
        // Selecting the same row again would needlessly scroll its content back.
        if let Some(row) = row.filter(|r| *r != at) {
            self.select_context_row(row);
        }
    }

    /// Select a block wherever it is, giving up whatever hides it.
    pub(in crate::tui) fn reveal_block(&mut self, block: usize) {
        self.inspector_filter = InspectorFilter::All;
        self.inspector_search.clear();
        self.next.context.selected = Selected::Block;
        self.select_inspector_block(Some(block));
        self.unfold_around(block);
    }

    fn unfold_around(&mut self, block: usize) {
        let key = self.current_turn().and_then(|t| {
            let b = t.blocks.get(block)?;
            Some((b.category, sub_group(b).map(String::from)))
        });
        if let Some((category, server)) = key {
            let shown = &mut self.next.context.shown;
            shown.insert((category, None), Shown::All);
            if server.is_some() {
                shown.insert((category, server), Shown::All);
            }
        }
    }

    pub(in crate::tui) fn remember_selection(&self) -> SelectionMemory {
        let block = self.context_block().and_then(|i| {
            let b = self.current_turn()?.blocks.get(i)?;
            Some((i, b.content_hash))
        });
        let target = block.and_then(|(i, _)| self.current_turn()?.blocks[i].live_target.clone());
        SelectionMemory {
            selected: self.next.context.selected.clone(),
            block,
            target,
            scroll: self.inspector_scroll,
        }
    }

    /// Stay on the same block, if this turn has it, or else at the start.
    pub(in crate::tui) fn restore_selection(&mut self, memory: SelectionMemory) {
        self.next.change = 0;
        let Some((at, hash)) = memory.block else {
            self.next.context.selected = memory.selected;
            return;
        };
        let block = self.current_turn().and_then(|t| {
            let same = |b: &&crate::model::ContextBlock| b.content_hash == hash;
            let found = t.blocks.get(at).filter(same);
            found
                .or_else(|| t.blocks.iter().find(same))
                .or_else(|| {
                    let target = Some(memory.target.as_ref()?);
                    t.blocks.iter().find(|b| b.live_target.as_ref() == target)
                })
                .map(|b| b.index)
        });
        let view = self.inspector_view();
        if view.rows.iter().any(|r| Some(r.block) == block) {
            self.next.context.selected = Selected::Block;
            self.select_inspector_block(block);
            self.inspector_scroll = memory.scroll;
        } else {
            self.next.context.selected = Selected::First;
        }
    }

    // ── Keys ─────────────────────────────────────────────────────────────────

    /// Go in: unfold or fold a group, show a block on its own.
    pub(super) fn enter_context_row(&mut self) {
        let view = self.context_view();
        match view.rows.get(self.context_row()) {
            Some(Row::Group(g)) => {
                // Folded, the largest, all of it, and around again.
                let fold = view.groups[*g].shown == Shown::All;
                self.fold_blocks(fold);
            }
            Some(Row::More(_)) => self.fold_blocks(false),
            Some(Row::Block(_)) => self.next.context.zoomed = true,
            Some(Row::Boundary) | None => {}
        }
    }

    /// Fold or unfold the group of the selected row. Folding moves to its header.
    pub(super) fn fold_blocks(&mut self, fold: bool) {
        let view = self.context_view();
        let at = self.context_row();
        let above = (0..=at.min(view.rows.len().saturating_sub(1))).rev();
        let mut headers = above.filter_map(|i| match view.rows.get(i) {
            Some(Row::Group(g)) => Some(&view.groups[*g]),
            _ => None,
        });
        // What is folded already folds the category around it.
        let group = headers.next().and_then(|g| {
            let outer = fold && g.shown == Shown::Nothing && g.key.1.is_some();
            if outer {
                headers.find(|g| g.key.1.is_none())
            } else {
                Some(g)
            }
        });
        let Some((key, shown, divided)) = group.map(|g| (g.key.clone(), g.shown, g.divided)) else {
            return;
        };
        if !self.search_query().is_empty() {
            self.notify("Groups stay unfolded while searching");
            return;
        }
        if fold {
            self.next.context.shown.insert(key.clone(), Shown::Nothing);
            self.next.context.selected = Selected::Group(key);
        } else {
            let is_category = key.1.is_none() && !divided;
            let next = match shown {
                Shown::Nothing if is_category => Shown::Largest,
                _ => Shown::All,
            };
            self.next.context.shown.insert(key, next);
        }
    }

    /// Call after editing the search.
    pub(in crate::tui) fn block_search_changed(&mut self) {
        self.next.context.selected = if self.inspector_search.is_empty() {
            Selected::First
        } else {
            Selected::Block
        };
        self.search_changed();
    }

    pub(super) fn clear_block_search(&mut self) {
        if let Some(block) = self.context_block() {
            self.unfold_around(block);
        }
        self.clear_search();
    }

    pub(super) fn clear_block_filter(&mut self) {
        if let Some(block) = self.context_block() {
            self.unfold_around(block);
        }
        self.apply_filter(InspectorFilter::All);
    }

    pub(super) fn step_block_match(&mut self, forward: bool) {
        if self.inspector_search.is_empty() {
            return;
        }
        let view = self.context_view();
        if let Some(Row::Group(g)) = view.rows.get(self.context_row()) {
            // From a header the next match is the first one below it.
            let start = view.groups[*g].members.start;
            self.next.context.selected = Selected::Block;
            self.select_inspector_row(start);
            if forward && view.blocks.rows[start].hits > 0 {
                return;
            }
        }
        self.step_match(forward);
        self.next.context.selected = Selected::Block;
    }

    pub(super) fn toggle_block_grouping(&mut self) {
        let block = self.context_block();
        self.inspector_grouped = !self.inspector_grouped;
        // A flat list is for reading along, groups are for finding what is large.
        self.inspector_sort_by_size = self.inspector_grouped;
        self.keep_block(block);
    }

    pub(super) fn toggle_block_sort(&mut self) {
        let block = self.context_block();
        self.inspector_sort_by_size = !self.inspector_sort_by_size;
        self.keep_block(block);
    }

    fn keep_block(&mut self, block: Option<usize>) {
        let Some(block) = block else {
            return;
        };
        let scroll = self.inspector_scroll;
        self.select_inspector_block(Some(block));
        self.next.context.selected = Selected::Block;
        self.inspector_scroll = scroll;
        if self.inspector_grouped {
            self.unfold_around(block);
        }
    }
}
