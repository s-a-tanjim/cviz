//! What the API counted but a transcript does not contain.
//!
//! Transcripts lack parts of what was sent. Adding the difference as blocks of their own makes
//! every turn as large as the API says, and shows how much of it cannot be looked at.

use crate::model::{BlockCategory, ContextBlock, INFERRED_GROUP, Turn};

/// Smaller differences between the reported and the visible prompt are estimation error.
const MIN_GAP: usize = 400;

/// How an agent's constant and changing gaps are explained.
pub(super) struct Gaps {
    pub fixed_label: &'static str,
    pub fixed_text: &'static str,
    pub rest_text: &'static str,
}

/// Put blocks for the gap at the start of every turn. `prompt_lens` holds how many of a turn's
/// blocks were sent; the rest is the response, which the reported input does not include. Every
/// turn with usage then adds up to its request and answer, as the usage index counts them.
pub(super) fn add_gap_blocks(turns: &mut [Turn], prompt_lens: &[usize], gaps: &Gaps) {
    // The part that every request has so far is what comes with the agent.
    let mut fixed = 0;
    for (turn, &prompt_len) in turns.iter_mut().zip(prompt_lens) {
        let visible: usize = turn.blocks[..prompt_len].iter().map(|b| b.tokens).sum();
        let input = turn.usage.as_ref().map_or(0, |u| u.input_tokens);
        let mut gap = input.saturating_sub(visible);
        if gap > MIN_GAP && (fixed == 0 || gap < fixed) {
            fixed = gap;
        }
        if input == 0 {
            gap = fixed; // Nothing to compare with; assume the usual.
        }
        // In every turn from the first one on, even if empty: blocks that come and go at the
        // start would look like changes that invalidate the prompt cache.
        if fixed > 0 {
            let start = fixed.min(gap);
            let blocks = [
                inferred(
                    BlockCategory::System,
                    gaps.fixed_label,
                    gaps.fixed_text,
                    start,
                ),
                inferred(
                    BlockCategory::Unitemised,
                    "not itemised in the transcript (inferred from API usage)",
                    gaps.rest_text,
                    gap - start,
                ),
            ];
            turn.blocks.splice(0..0, blocks);
        }
        if input > 0 {
            let response = if fixed > 0 {
                prompt_len + 2
            } else {
                prompt_len
            };
            match_reported(turn, response);
        }
    }
    hint_sizes(turns);
}

/// Make a turn exactly as large as its request and answer were, so that every list and header
/// gives the same figure. A wide margin is left to `finalize_session`, which also flags it.
fn match_reported(turn: &mut Turn, response: usize) {
    let Some(usage) = &turn.usage else {
        return;
    };
    let output = usage.output_tokens;
    let reported = usage.input_tokens + output;
    let answer = &mut turn.blocks[response..];
    let visible: usize = answer.iter().map(|b| b.tokens).sum();
    // What the model put out and the transcript lacks is its thinking.
    let hidden = |b: &&mut ContextBlock| b.category == BlockCategory::Thinking && b.tokens == 0;
    if let Some(thinking) = answer.iter_mut().find(hidden) {
        thinking.tokens = output.saturating_sub(visible);
    }

    let sum: usize = turn.blocks.iter().map(|b| b.tokens).sum();
    if sum < reported
        && let Some(rest) =
            (turn.blocks.iter_mut()).find(|b| b.category == BlockCategory::Unitemised)
    {
        rest.tokens += reported - sum;
        return;
    }
    // The rest is estimation error.
    if sum == 0 || sum.abs_diff(reported) > reported / 5 {
        return;
    }
    let factor = reported as f64 / sum as f64;
    for block in &mut turn.blocks {
        block.tokens = (block.tokens as f64 * factor) as usize;
    }
    let sum: usize = turn.blocks.iter().map(|b| b.tokens).sum();
    if let Some(largest) = turn.blocks.iter_mut().max_by_key(|b| b.tokens) {
        largest.tokens = (largest.tokens + reported).saturating_sub(sum);
    }
}

/// Let turns without usage borrow the figure of the nearest turn that has one, so that they
/// cannot come out many times too large unnoticed.
fn hint_sizes(turns: &mut [Turn]) {
    let known: Vec<(usize, usize)> = turns
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let u = t.usage.as_ref().filter(|u| u.input_tokens > 0)?;
            Some((i, u.input_tokens + u.output_tokens))
        })
        .collect();
    for (i, turn) in turns.iter_mut().enumerate() {
        if turn.usage.as_ref().is_none_or(|u| u.input_tokens == 0) {
            let after = known.partition_point(|(at, _)| *at < i);
            let near = known[after.saturating_sub(1)..].iter().take(2);
            turn.size_hint = near.min_by_key(|(at, _)| at.abs_diff(i)).map(|k| k.1);
        }
    }
}

fn inferred(category: BlockCategory, label: &str, text: &str, tokens: usize) -> ContextBlock {
    let mut b = ContextBlock::new(category, "system", label, text, tokens);
    b.source_group = Some(INFERRED_GROUP.to_string());
    b.cache_breakpoint = category == BlockCategory::System;
    b
}
