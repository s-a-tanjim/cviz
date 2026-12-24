//! The session over time: when each block entered and left the window, what it cost to keep it
//! there, and why a request could not use the prompt cache.

use crate::analysis::prefix_mutation;
use crate::model::{BlockCategory, ContextBlock, Session, Turn, hash_str};
use crate::parsers::prompt::{clean_prompt, command_line};
use crate::tokenizer::{ModelPricing, model_pricing};
use chrono::TimeDelta;
use std::collections::HashMap;
use std::ops::Range;

/// Less than this is not worth calling a loss.
const MIN_LOSS: usize = 5_000;
/// The default lifetime of a prompt cache entry.
const CACHE_LIFETIME: TimeDelta = TimeDelta::minutes(5);

/// One block from the turn it entered the window to the turn it left. Turns count from 0.
#[derive(Debug, Clone)]
pub struct BlockLife {
    pub category: BlockCategory,
    pub label: String,
    /// Where it comes from, like the server of a tool definition.
    pub group: Option<String>,
    pub tool: Option<String>,
    pub path: Option<String>,
    /// Turns it was part of. More than one range if it left and came back.
    pub spans: Vec<Range<usize>>,
    /// Its place among the blocks of the last turn that has it.
    pub last_index: usize,
    /// Size when it was largest; only inferred blocks change theirs.
    pub tokens: usize,
    /// Its tokens added up over every turn it was part of.
    pub carried: u64,
    pub cost: f64,
}

impl BlockLife {
    pub fn first_turn(&self) -> usize {
        self.spans[0].start
    }

    pub fn last_turn(&self) -> usize {
        self.spans[self.spans.len() - 1].end - 1
    }

    /// Number of turns it was part of.
    pub fn turns(&self) -> usize {
        self.spans.iter().map(Range::len).sum()
    }

    pub fn is_in(&self, turn: usize) -> bool {
        self.spans.iter().any(|s| s.contains(&turn))
    }
}

/// Why tokens that were in the cache had to be processed again.
#[derive(Debug, Clone, PartialEq)]
pub enum LossCause {
    /// A block in the middle changed, which invalidates all that follows. Holds its index.
    Changed(usize),
    /// Another model has its own cache.
    ModelSwitch,
    /// Nothing was sent for longer than the cache lives.
    Idle(TimeDelta),
    /// The provider dropped it, or something changed that the transcript does not show.
    Unknown,
}

#[derive(Debug, Clone)]
pub struct CacheLoss {
    pub tokens: usize,
    /// What it cost more than reading the same tokens from the cache.
    pub cost: f64,
    pub cause: LossCause,
}

/// What one turn did and cost.
#[derive(Debug, Clone, Default)]
pub struct TurnFacts {
    pub cost: f64,
    pub loss: Option<CacheLoss>,
    /// The user's message that this turn answers first, as a block index.
    pub prompt: Option<usize>,
    /// The new blocks that tell best what happened, most telling first.
    pub news: Vec<usize>,
}

#[derive(Debug, Default)]
pub struct History {
    pub lives: Vec<BlockLife>,
    pub turns: Vec<TurnFacts>,
    /// For each turn, the life of each of its blocks.
    ids: Vec<Vec<u32>>,
}

impl History {
    pub fn of(session: &Session) -> Self {
        let mut history = Self::default();
        let mut gone: HashMap<(u64, u64), Vec<u32>> = HashMap::new();
        let reports_cache = (session.turns.iter())
            .any(|t| t.usage.as_ref().is_some_and(|u| u.cache_read_tokens > 0));
        for (at, turn) in session.turns.iter().enumerate() {
            let previous = at.checked_sub(1).map(|p| &session.turns[p]);
            history.place_blocks(at, turn, previous, &mut gone);
            let price = pricing(session, turn);
            let mut facts = TurnFacts::default();
            for (block, cost) in block_costs(turn, price).enumerate() {
                let life = &mut history.lives[history.ids[at][block] as usize];
                life.cost += cost;
                facts.cost += cost;
            }
            // Payloads end with the request; what came back is only known as a figure.
            let answer = turn.usage.as_ref().map_or(0, |u| {
                let shown = turn.total_tokens.saturating_sub(u.input_tokens);
                u.output_tokens.saturating_sub(shown)
            });
            facts.cost += answer as f64 * price.output_per_m / 1_000_000.0;
            facts.loss = previous.and_then(|p| cache_loss(p, turn, reports_cache, price));
            history.describe(at, turn, &mut facts);
            history.turns.push(facts);
        }
        history
    }

    pub fn life_of(&self, turn: usize, block: usize) -> Option<&BlockLife> {
        let id = *self.ids.get(turn)?.get(block)?;
        self.lives.get(id as usize)
    }

    /// Estimated cost of the turns up to and including `turn`.
    pub fn cost_until(&self, turn: usize) -> f64 {
        self.turns.iter().take(turn + 1).map(|t| t.cost).sum()
    }

    /// How many more turns fit into the window at the pace of the latest ones, if that is
    /// close enough to matter.
    pub fn turns_left(session: &Session) -> Option<usize> {
        const PACE: usize = 20;
        const SOON: usize = 50;
        let turns = &session.turns;
        let last = turns.len().checked_sub(1)?;
        // A compaction starts over.
        let start = turns.iter().rposition(|t| t.compaction.is_some());
        let from = start.unwrap_or(0).max(last.saturating_sub(PACE));
        if last - from < 3 {
            return None;
        }
        let now = turns[last].total_tokens;
        let grown = now.checked_sub(turns[from].total_tokens)?;
        let room = session.context_limit.checked_sub(now)?;
        let left = (room * (last - from)).checked_div(grown)?;
        (left <= SOON).then_some(left)
    }

    /// Match the blocks of a turn to those of the one before, or to ones that had left.
    fn place_blocks(
        &mut self,
        at: usize,
        turn: &Turn,
        previous: Option<&Turn>,
        gone: &mut HashMap<(u64, u64), Vec<u32>>,
    ) {
        let old = previous.map_or(&[][..], |t| &t.blocks);
        let old_ids = at.checked_sub(1).map_or(&[][..], |p| &self.ids[p]);
        // Nearly all of a turn is what the one before had, in the same place.
        let same = (old.iter().zip(&turn.blocks))
            .take_while(|(a, b)| a.content_hash == b.content_hash && a.label == b.label)
            .count();
        let mut ids: Vec<u32> = old_ids[..same].to_vec();
        for (block, id) in old[same..].iter().zip(&old_ids[same..]) {
            gone.entry(key(block)).or_default().push(*id);
        }
        // The first of several equal blocks is the oldest.
        for block in &old[same..] {
            if let Some(ids) = gone.get_mut(&key(block)) {
                ids.sort_unstable_by(|a, b| b.cmp(a));
            }
        }
        for block in &turn.blocks[same..] {
            let back = gone.get_mut(&key(block)).and_then(Vec::pop);
            ids.push(back.unwrap_or_else(|| {
                self.lives.push(BlockLife {
                    category: block.category,
                    label: block.label.clone(),
                    group: block.source_group.clone(),
                    tool: block.tool_name.clone(),
                    path: block.file_path.clone(),
                    spans: Vec::new(),
                    last_index: 0,
                    tokens: 0,
                    carried: 0,
                    cost: 0.0,
                });
                (self.lives.len() - 1) as u32
            }));
        }
        // Blocks without content all look alike, so only the turn before can tell them apart.
        for block in old[same..].iter().filter(|b| b.content.is_empty()) {
            gone.remove(&key(block));
        }
        for (index, (block, id)) in turn.blocks.iter().zip(&ids).enumerate() {
            let life = &mut self.lives[*id as usize];
            match life.spans.last_mut() {
                Some(span) if span.end == at => span.end = at + 1,
                _ => life.spans.push(at..at + 1),
            }
            life.last_index = index;
            life.tokens = life.tokens.max(block.tokens);
            life.carried += block.tokens as u64;
        }
        self.ids.push(ids);
    }

    fn describe(&self, at: usize, turn: &Turn, facts: &mut TurnFacts) {
        let is_new = |b: &&ContextBlock| {
            self.life_of(at, b.index)
                .is_some_and(|l| l.first_turn() == at)
        };
        // The first turn holds everything that came before it.
        let new = || turn.blocks.iter().filter(is_new);
        let is_prompt =
            |b: &&ContextBlock| b.category == BlockCategory::User && prompt_text(b).is_some();
        facts.prompt = new().rfind(is_prompt).map(|b| b.index);
        for category in [
            BlockCategory::ToolCall,
            BlockCategory::Assistant,
            BlockCategory::ToolResult,
            BlockCategory::Thinking,
        ] {
            let found = new().filter(|b| b.category == category).map(|b| b.index);
            facts.news.extend(found);
            if !facts.news.is_empty() {
                break;
            }
        }
    }
}

/// What the user typed, without what the agent wrapped around it or sent in their name.
pub fn prompt_text(block: &ContextBlock) -> Option<String> {
    if block.role != "user" {
        return None;
    }
    clean_prompt(&block.content).or_else(|| command_line(&block.content))
}

fn key(block: &ContextBlock) -> (u64, u64) {
    (block.content_hash, hash_str(&block.label))
}

fn pricing(session: &Session, turn: &Turn) -> ModelPricing {
    let model = turn.model.as_deref().unwrap_or(&session.model);
    let prompt = turn.usage.as_ref().map_or(0, |u| u.input_tokens);
    model_pricing(
        model,
        if prompt > 0 {
            prompt
        } else {
            turn.total_tokens
        },
    )
}

/// What each block of a turn cost. The cache covers a prefix and the answer comes last, so a
/// block's position decides which price its tokens have.
fn block_costs(turn: &Turn, price: ModelPricing) -> impl Iterator<Item = f64> {
    let total = turn.total_tokens;
    let sent = turn.usage.as_ref().map_or(0, |u| u.input_tokens);
    let writes = turn.usage.as_ref().map_or(0, |u| u.cache_write_tokens);
    let input = if sent > 0 { sent.min(total) } else { total };
    let read = turn.cache_prefix_tokens.min(input);
    // What is written to the cache comes right after what was read from it.
    let written = (read + writes).min(input);
    let zones = [
        (0..read, price.cache_read_per_m),
        (read..written, price.cache_write_per_m),
        (written..input, price.input_per_m),
        (input..total, price.output_per_m),
    ];
    let mut start = 0;
    let sizes: Vec<usize> = turn.blocks.iter().map(|b| b.tokens).collect();
    sizes.into_iter().map(move |tokens| {
        let end = start + tokens;
        let cost: f64 = (zones.iter())
            .map(|(zone, per_m)| {
                let overlap = end.min(zone.end).saturating_sub(start.max(zone.start));
                overlap as f64 * per_m
            })
            .sum();
        start = end;
        cost / 1_000_000.0
    })
}

fn cache_loss(
    previous: &Turn,
    turn: &Turn,
    reports_cache: bool,
    price: ModelPricing,
) -> Option<CacheLoss> {
    if turn.compaction.is_some() {
        return None;
    }
    let mutation = prefix_mutation(previous, turn);
    // What the previous request sent could have been read from the cache by this one.
    let sent = match (&previous.usage, &turn.usage) {
        (Some(before), Some(now)) if reports_cache => before.input_tokens.min(now.input_tokens),
        (Some(_), None) | (None, Some(_)) if reports_cache => return None,
        _ => mutation.as_ref()?.invalidated_tokens + turn.cache_prefix_tokens,
    };
    let tokens = sent.saturating_sub(turn.cache_prefix_tokens);
    if tokens < MIN_LOSS || tokens * 5 < sent {
        return None;
    }
    let idle = match (previous.timestamp, turn.timestamp) {
        (Some(before), Some(now)) => now - before,
        _ => TimeDelta::zero(),
    };
    let cause = if previous.model.is_some() && turn.model.is_some() && previous.model != turn.model
    {
        LossCause::ModelSwitch
    } else if let Some(m) = mutation {
        LossCause::Changed(m.block_index)
    } else if idle > CACHE_LIFETIME {
        LossCause::Idle(idle)
    } else {
        LossCause::Unknown
    };
    let writes = turn
        .usage
        .as_ref()
        .is_some_and(|u| u.cache_write_tokens > 0);
    let paid = if writes {
        price.cache_write_per_m
    } else {
        price.input_per_m
    };
    let extra = (paid - price.cache_read_per_m).max(0.0);
    Some(CacheLoss {
        tokens,
        cost: tokens as f64 * extra / 1_000_000.0,
        cause,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::finalize_session;
    use crate::demo::build_demo_session;

    #[test]
    fn the_pace_of_the_latest_turns_says_when_the_window_is_full() {
        let mut s = build_demo_session();
        assert_eq!(History::turns_left(&s), None, "just compacted");
        s.turns.truncate(5);
        // 116k in four turns, 37k left.
        assert_eq!(History::turns_left(&s), Some(1));
        s.context_limit = 10_000_000;
        assert_eq!(History::turns_left(&s), None, "far away");
    }
    use crate::model::TokenUsage;
    use chrono::Utc;

    fn block(category: BlockCategory, name: &str, tokens: usize) -> ContextBlock {
        ContextBlock::new(category, "user", name, name, tokens)
    }

    fn session(turns: &[&[(&str, usize)]]) -> Session {
        let mut s = build_demo_session();
        s.model = "claude-opus-5-6".into();
        s.turns = (turns.iter().enumerate())
            .map(|(i, blocks)| {
                let mut turn = Turn::new(i + 1);
                let user =
                    |(name, tokens): &(&str, usize)| block(BlockCategory::User, name, *tokens);
                turn.blocks = blocks.iter().map(user).collect();
                turn
            })
            .collect();
        finalize_session(&mut s);
        s
    }

    fn life<'a>(history: &'a History, label: &str) -> &'a BlockLife {
        history.lives.iter().find(|l| l.label == label).unwrap()
    }

    #[test]
    fn blocks_live_from_entry_to_exit() {
        let s = session(&[
            &[("a", 10), ("b", 20)],
            &[("a", 10), ("b", 20), ("c", 5), ("c", 5)],
            &[("sum", 3), ("c", 5)],
            &[("sum", 3), ("c", 5), ("a", 10)],
        ]);
        let h = History::of(&s);
        assert_eq!(life(&h, "a").spans, [0..2, 3..4], "left and came back");
        assert_eq!(life(&h, "a").carried, 30);
        assert_eq!((life(&h, "b").turns(), life(&h, "b").last_turn()), (2, 1));
        let twins: Vec<_> = h.lives.iter().filter(|l| l.label == "c").collect();
        assert_eq!(twins.len(), 2, "equal blocks side by side are two");
        assert_eq!(
            twins[0].spans.as_slice(),
            std::slice::from_ref(&(1..4)),
            "the older one stays"
        );
        assert_eq!(twins[1].spans.as_slice(), std::slice::from_ref(&(1..2)));
        assert_eq!(h.life_of(3, 2).unwrap().label, "a");
        assert!(life(&h, "sum").is_in(2) && !life(&h, "sum").is_in(1));
        for l in &h.lives {
            let turn = &s.turns[l.last_turn()];
            assert_eq!(turn.blocks[l.last_index].label, l.label);
        }
    }

    #[test]
    fn costs_follow_the_position_and_add_up() {
        let mut s = session(&[&[("old", 1_000_000), ("new", 1_000_000), ("answer", 100_000)]]);
        s.turns[0].usage = Some(TokenUsage {
            input_tokens: 2_000_000,
            output_tokens: 100_000,
            cache_read_tokens: 1_000_000,
            cache_write_tokens: 500_000,
            reasoning_tokens: 0,
        });
        finalize_session(&mut s);
        let h = History::of(&s);
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} vs {b}");
        near(life(&h, "old").cost, 0.20);
        near(life(&h, "new").cost, 0.5 * 5.0 + 0.5 * 4.0);
        near(life(&h, "answer").cost, 0.1 * 20.0);
        near(h.turns[0].cost, 0.20 + 4.5 + 2.0);
        near(h.cost_until(0), h.turns[0].cost);
    }

    #[test]
    fn a_lost_cache_has_a_cause() {
        let start = Utc::now();
        let grow: &[(&str, usize)] = &[("a", 50_000)];
        let mut s = session(&[grow; 5]);
        let minutes = [0, 1, 20, 21, 22];
        let reads = [0, 50_000, 0, 0, 10_000];
        for (i, turn) in s.turns.iter_mut().enumerate() {
            turn.timestamp = Some(start + TimeDelta::minutes(minutes[i]));
            turn.model = Some(
                if i < 3 {
                    "claude-opus-5-6"
                } else {
                    "claude-sonnet-5-6"
                }
                .into(),
            );
            turn.usage = Some(TokenUsage {
                input_tokens: 50_000,
                cache_read_tokens: reads[i],
                ..TokenUsage::default()
            });
        }
        finalize_session(&mut s);
        assert!(
            s.turns[2].blocks.iter().all(|b| !b.cached),
            "sent again in full"
        );
        let h = History::of(&s);
        let cause = |i: usize| h.turns[i].loss.as_ref().map(|l| l.cause.clone());
        assert_eq!((cause(0), cause(1)), (None, None));
        assert_eq!(cause(2), Some(LossCause::Idle(TimeDelta::minutes(19))));
        assert_eq!(cause(3), Some(LossCause::ModelSwitch));
        assert_eq!(cause(4), Some(LossCause::Unknown));
        assert_eq!(h.turns[4].loss.as_ref().unwrap().tokens, 40_000);
    }

    #[test]
    fn the_demo_loses_its_cache_to_a_changed_block() {
        let s = build_demo_session();
        let h = History::of(&s);
        let lost: Vec<usize> = (0..h.turns.len())
            .filter(|&i| h.turns[i].loss.is_some())
            .collect();
        assert_eq!(lost, [3]);
        let loss = h.turns[3].loss.as_ref().unwrap();
        let LossCause::Changed(block) = loss.cause else {
            panic!("{loss:?}")
        };
        assert!(s.turns[3].blocks[block].label.contains("git status"));
        assert!(loss.cost > 0.0);
    }
}
