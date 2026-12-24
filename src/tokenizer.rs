use crate::model::hash_str;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use tiktoken_rs::{CoreBPE, cl100k_base, o200k_base};

type TokenCacheMap = HashMap<(u8, u64, usize), usize>;

static O200K: OnceLock<Option<CoreBPE>> = OnceLock::new();
static CL100K: OnceLock<Option<CoreBPE>> = OnceLock::new();
static TOKEN_CACHE: OnceLock<RwLock<TokenCacheMap>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenizerKind {
    O200k,
    Cl100k,
}

impl TokenizerKind {
    pub fn for_model(model: &str) -> Self {
        let m = model.to_lowercase();
        if m.contains("claude") || m.contains("gpt-3.5") || m.contains("gpt-4-turbo") {
            Self::Cl100k
        } else {
            Self::O200k
        }
    }

    fn cache_id(self) -> u8 {
        match self {
            Self::O200k => 1,
            Self::Cl100k => 2,
        }
    }
}

fn cache() -> &'static RwLock<HashMap<(u8, u64, usize), usize>> {
    TOKEN_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn get_bpe(kind: TokenizerKind) -> Option<&'static CoreBPE> {
    match kind {
        TokenizerKind::O200k => O200K.get_or_init(|| o200k_base().ok()).as_ref(),
        TokenizerKind::Cl100k => CL100K.get_or_init(|| cl100k_base().ok()).as_ref(),
    }
}

/// Count tokens for text using cached tiktoken BPE (falling back cleanly to char heuristic).
pub fn count_tokens(text: &str, model: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let kind = TokenizerKind::for_model(model);
    count_tokens_with_kind(text, kind)
}

pub fn count_tokens_with_kind(text: &str, kind: TokenizerKind) -> usize {
    if text.is_empty() {
        return 0;
    }
    let key = (kind.cache_id(), hash_str(text), text.len());
    if let Ok(guard) = cache().read()
        && let Some(&cached) = guard.get(&key)
    {
        return cached;
    }

    let count = if text.len() > 400_000 {
        // Guard against slow BPE encoding on multi-megabyte binary/base64 blobs
        approx_tokens(text)
    } else if let Some(bpe) = get_bpe(kind) {
        bpe.encode_with_special_tokens(text).len()
    } else {
        approx_tokens(text)
    };

    if let Ok(mut guard) = cache().write() {
        if guard.len() > 20_000 {
            guard.clear();
        }
        guard.insert(key, count);
    }

    count
}

pub fn approx_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    ((text.len() as f64) / 3.8).ceil() as usize
}

/// Infer default context window limit (in tokens) from a model identifier.
pub fn model_context_limit(model: &str) -> usize {
    let m = model.to_lowercase();
    if m.contains("[1m]") || m.contains("1m") {
        return 1_000_000;
    }
    if m.contains("gemini-2.5")
        || m.contains("gemini-2.0")
        || m.contains("gemini-3")
        || m.contains("gemini-4")
        || m.contains("gemini-1.5-pro")
        || m.contains("gemini-1.5-flash")
        || m.contains("gemini")
    {
        return 1_000_000;
    }
    if m.contains("gpt-4.1") {
        return 1_047_576;
    }
    if m.contains("gpt-5") || m.contains("codex") {
        return 400_000;
    }
    if let Some((family, version)) = claude_version(model) {
        let has_1m = match family {
            ClaudeFamily::Fable => true,
            ClaudeFamily::Opus | ClaudeFamily::Sonnet => version >= (4, 6),
            ClaudeFamily::Haiku => version >= (5, 5),
        };
        return if has_1m { 1_000_000 } else { 200_000 };
    }
    if m.contains("claude") {
        return 200_000;
    }
    if m.contains("o1") || m.contains("o3") || m.contains("o4") {
        return 200_000;
    }
    if m.contains("gpt-4o")
        || m.contains("gpt-4-turbo")
        || m.contains("deepseek")
        || m.contains("qwen")
        || m.contains("llama-3")
    {
        return 128_000;
    }
    if m.contains("gpt-4") {
        return 32_768;
    }
    200_000
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaudeFamily {
    /// Also Mythos, which shares Fable's prices and limits.
    Fable,
    Opus,
    Sonnet,
    Haiku,
}

/// Family and (major, minor) version of a Claude model id. Understands `claude-opus-5-5`,
/// `claude-3-5-haiku-20241022`, dotted versions, `[1m]` suffixes and Bedrock/Vertex decoration.
/// The version is (0, 0) for bare aliases such as `opus`.
fn claude_version(model: &str) -> Option<(ClaudeFamily, (u32, u32))> {
    let id = model.to_lowercase();
    let parts: Vec<&str> = id.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let (at, family) = parts.iter().enumerate().find_map(|(i, part)| {
        let family = match *part {
            "fable" | "mythos" => ClaudeFamily::Fable,
            "opus" => ClaudeFamily::Opus,
            "sonnet" => ClaudeFamily::Sonnet,
            "haiku" => ClaudeFamily::Haiku,
            _ => return None,
        };
        Some((i, family))
    })?;
    // Longer numbers are release dates.
    let number = |part: &&str| part.parse().ok().filter(|_| part.len() <= 2);
    let version = |parts: &[&str]| {
        let mut numbers = parts.iter().map_while(number);
        Some((numbers.next()?, numbers.next().unwrap_or(0)))
    };
    // `claude-opus-4-1`, or the older `claude-3-5-sonnet`
    let version = version(&parts[at + 1..])
        .or_else(|| {
            let claude = parts[..at].iter().position(|p| *p == "claude")?;
            version(&parts[claude + 1..at])
        })
        .unwrap_or((0, 0));
    Some((family, version))
}

/// Approximate USD pricing per 1M tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelPricing {
    pub input_per_m: f64,
    pub cache_read_per_m: f64,
    /// Default (for Claude: 5-minute) cache lifetime.
    pub cache_write_per_m: f64,
    /// 1-hour cache lifetime.
    pub cache_write_1h_per_m: f64,
    pub output_per_m: f64,
}

impl ModelPricing {
    /// Anthropic charges cache writes at 1.25x input for 5 minutes and 2x for 1 hour.
    fn claude(input: f64, cache_read: f64, output: f64) -> Self {
        Self {
            input_per_m: input,
            cache_read_per_m: cache_read,
            cache_write_per_m: input * 1.25,
            cache_write_1h_per_m: input * 2.0,
            output_per_m: output,
        }
    }
}

/// Prices of the listed or, for versions newer than this table, the latest listed model.
fn claude_pricing(family: ClaudeFamily, version: (u32, u32), prompt_tokens: usize) -> ModelPricing {
    let (input, cache_read, output) = match family {
        ClaudeFamily::Fable if version >= (5, 2) => (8.0, 0.20, 40.0),
        ClaudeFamily::Fable if version >= (5, 1) => (10.0, 0.25, 50.0),
        ClaudeFamily::Fable => (10.0, 1.0, 50.0),
        ClaudeFamily::Opus if version >= (5, 5) => (4.0, 0.20, 20.0),
        ClaudeFamily::Opus if version >= (4, 5) => (5.0, 0.50, 25.0),
        ClaudeFamily::Opus => (15.0, 1.50, 75.0),
        ClaudeFamily::Sonnet if version >= (5, 5) => (2.0, 0.10, 10.0),
        ClaudeFamily::Sonnet if version >= (5, 0) => (2.0, 0.20, 10.0),
        ClaudeFamily::Sonnet => (3.0, 0.30, 15.0),
        ClaudeFamily::Haiku if version >= (5, 5) && prompt_tokens > 100_000 => (0.50, 0.05, 2.50),
        ClaudeFamily::Haiku if version >= (5, 5) => (0.10, 0.01, 0.50),
        ClaudeFamily::Haiku if version >= (4, 5) => (1.0, 0.10, 5.0),
        ClaudeFamily::Haiku => (0.80, 0.08, 4.0),
    };
    ModelPricing::claude(input, cache_read, output)
}

/// Prices for one request; some models charge more when the whole prompt, cached part
/// included, is long.
pub fn model_pricing(model: &str, prompt_tokens: usize) -> ModelPricing {
    if let Some((family, version)) = claude_version(model) {
        return claude_pricing(family, version, prompt_tokens);
    }
    let m = model.to_lowercase();
    if m.contains("gpt-5") || m.contains("o3") || m.contains("o1") {
        ModelPricing {
            input_per_m: 2.0,
            cache_read_per_m: 0.50,
            cache_write_per_m: 2.0,
            cache_write_1h_per_m: 2.0,
            output_per_m: 10.0,
        }
    } else if m.contains("gpt-4o-mini") || m.contains("o4-mini") {
        ModelPricing {
            input_per_m: 0.15,
            cache_read_per_m: 0.075,
            cache_write_per_m: 0.15,
            cache_write_1h_per_m: 0.15,
            output_per_m: 0.60,
        }
    } else if m.contains("gpt-4") {
        ModelPricing {
            input_per_m: 2.50,
            cache_read_per_m: 1.25,
            cache_write_per_m: 2.50,
            cache_write_1h_per_m: 2.50,
            output_per_m: 10.0,
        }
    } else if m.contains("gemini") && m.contains("flash") {
        ModelPricing {
            input_per_m: 0.15,
            cache_read_per_m: 0.0375,
            cache_write_per_m: 0.15,
            cache_write_1h_per_m: 0.15,
            output_per_m: 0.60,
        }
    } else if m.contains("gemini") {
        ModelPricing {
            input_per_m: 1.25,
            cache_read_per_m: 0.31,
            cache_write_per_m: 1.25,
            cache_write_1h_per_m: 1.25,
            output_per_m: 10.0,
        }
    } else {
        ModelPricing::claude(3.0, 0.30, 15.0)
    }
}

/// Estimated cost of one request. `total_input` includes cached tokens; cache writes are taken
/// to have the default lifetime.
pub fn estimate_turn_cost_usd(
    model: &str,
    total_input: usize,
    cache_read: usize,
    cache_write: usize,
    output: usize,
) -> f64 {
    estimate_request_cost_usd(model, total_input, cache_read, cache_write, 0, output)
}

/// Like [`estimate_turn_cost_usd`], for requests that report how much of `cache_write` was
/// written with a 1-hour lifetime.
pub fn estimate_request_cost_usd(
    model: &str,
    total_input: usize,
    cache_read: usize,
    cache_write: usize,
    cache_write_1h: usize,
    output: usize,
) -> f64 {
    let p = model_pricing(model, total_input);
    let uncached = total_input
        .saturating_sub(cache_read)
        .saturating_sub(cache_write);
    let long = cache_write_1h.min(cache_write);
    (uncached as f64 * p.input_per_m
        + cache_read as f64 * p.cache_read_per_m
        + (cache_write - long) as f64 * p.cache_write_per_m
        + long as f64 * p.cache_write_1h_per_m
        + output as f64 * p.output_per_m)
        / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_ids_resolve_to_their_own_price_and_window() {
        // (id, input, cache read, output, context window)
        let cases = [
            ("claude-fable-5-2", 8.0, 0.20, 40.0, 1_000_000),
            ("claude-mythos-5-1", 10.0, 0.25, 50.0, 1_000_000),
            ("claude-fable-5", 10.0, 1.0, 50.0, 1_000_000),
            ("claude-opus-5-6", 4.0, 0.20, 20.0, 1_000_000),
            ("claude-opus-5-5-20261101", 4.0, 0.20, 20.0, 1_000_000),
            ("claude-opus-5.5[1m]", 4.0, 0.20, 20.0, 1_000_000),
            ("claude-opus-5-20260401", 5.0, 0.50, 25.0, 1_000_000),
            (
                "us.anthropic.claude-opus-4-6-v1:0",
                5.0,
                0.50,
                25.0,
                1_000_000,
            ),
            ("claude-opus-4-5-20251101", 5.0, 0.50, 25.0, 200_000),
            ("claude-opus-4-1@20250805", 15.0, 1.50, 75.0, 200_000),
            ("claude-opus-4-20250514", 15.0, 1.50, 75.0, 200_000),
            ("claude-3-opus-20240229", 15.0, 1.50, 75.0, 200_000),
            ("anthropic.claude-sonnet-5-6", 2.0, 0.10, 10.0, 1_000_000),
            ("claude-sonnet-5", 2.0, 0.20, 10.0, 1_000_000),
            ("claude-sonnet-4-6", 3.0, 0.30, 15.0, 1_000_000),
            ("claude-sonnet-4-5[1m]", 3.0, 0.30, 15.0, 1_000_000),
            ("claude-3-7-sonnet-latest", 3.0, 0.30, 15.0, 200_000),
            ("claude-haiku-5-5", 0.10, 0.01, 0.50, 1_000_000),
            ("claude-haiku-4-5-20251001", 1.0, 0.10, 5.0, 200_000),
            ("claude-3-5-haiku-20241022", 0.80, 0.08, 4.0, 200_000),
        ];
        for (id, input, read, output, window) in cases {
            let want = ModelPricing::claude(input, read, output);
            assert_eq!(model_pricing(id, 1_000), want, "{id}");
            assert_eq!(model_context_limit(id), window, "{id}");
        }
    }

    #[test]
    fn haiku_long_prompts_and_cache_lifetimes() {
        assert_eq!(model_pricing("claude-haiku-5-5", 100_000).input_per_m, 0.10);
        assert_eq!(model_pricing("claude-haiku-5-5", 100_001).input_per_m, 0.50);

        // 10 uncached, 20 read, 40 written (30 of them for an hour), 5 output.
        let cost = estimate_request_cost_usd("claude-opus-5-5", 70, 20, 40, 30, 5);
        let want = (10.0 * 4.0 + 20.0 * 0.2 + 10.0 * 5.0 + 30.0 * 8.0 + 5.0 * 20.0) / 1e6;
        assert!((cost - want).abs() < 1e-12);
    }

    #[test]
    fn other_vendors_keep_their_family_price() {
        assert_eq!(model_pricing("gpt-5-codex", 1).input_per_m, 2.0);
        assert_eq!(model_pricing("gemini-4-neon-high", 1).input_per_m, 1.25);
        assert_eq!(model_pricing("gpt-6-astra", 1).input_per_m, 3.0);
        assert_eq!(model_context_limit("gpt-4o"), 128_000);
    }
}
