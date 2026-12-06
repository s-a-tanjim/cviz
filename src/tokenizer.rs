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

/// Approximate USD pricing per 1M tokens: (input, cache_read, cache_write, output).
#[derive(Debug, Clone, Copy)]
pub struct ModelPricing {
    pub input_per_m: f64,
    pub cache_read_per_m: f64,
    pub cache_write_per_m: f64,
    pub output_per_m: f64,
}

pub fn model_pricing(model: &str) -> ModelPricing {
    let m = model.to_lowercase();
    if m.contains("opus") {
        ModelPricing {
            input_per_m: 15.0,
            cache_read_per_m: 1.5,
            cache_write_per_m: 18.75,
            output_per_m: 75.0,
        }
    } else if m.contains("sonnet") {
        ModelPricing {
            input_per_m: 3.0,
            cache_read_per_m: 0.30,
            cache_write_per_m: 3.75,
            output_per_m: 15.0,
        }
    } else if m.contains("haiku") {
        ModelPricing {
            input_per_m: 0.80,
            cache_read_per_m: 0.08,
            cache_write_per_m: 1.0,
            output_per_m: 4.0,
        }
    } else if m.contains("gpt-5") || m.contains("o3") || m.contains("o1") {
        ModelPricing {
            input_per_m: 2.0,
            cache_read_per_m: 0.50,
            cache_write_per_m: 2.0,
            output_per_m: 10.0,
        }
    } else if m.contains("gpt-4o-mini") || m.contains("o4-mini") {
        ModelPricing {
            input_per_m: 0.15,
            cache_read_per_m: 0.075,
            cache_write_per_m: 0.15,
            output_per_m: 0.60,
        }
    } else if m.contains("gpt-4") {
        ModelPricing {
            input_per_m: 2.50,
            cache_read_per_m: 1.25,
            cache_write_per_m: 2.50,
            output_per_m: 10.0,
        }
    } else if m.contains("gemini") && m.contains("flash") {
        ModelPricing {
            input_per_m: 0.15,
            cache_read_per_m: 0.0375,
            cache_write_per_m: 0.15,
            output_per_m: 0.60,
        }
    } else if m.contains("gemini") {
        ModelPricing {
            input_per_m: 1.25,
            cache_read_per_m: 0.31,
            cache_write_per_m: 1.25,
            output_per_m: 10.0,
        }
    } else {
        ModelPricing {
            input_per_m: 3.0,
            cache_read_per_m: 0.30,
            cache_write_per_m: 3.75,
            output_per_m: 15.0,
        }
    }
}

pub fn estimate_turn_cost_usd(
    model: &str,
    total_input: usize,
    cache_read: usize,
    cache_write: usize,
    output: usize,
) -> f64 {
    let p = model_pricing(model);
    let uncached = total_input
        .saturating_sub(cache_read)
        .saturating_sub(cache_write);
    (uncached as f64 * p.input_per_m
        + cache_read as f64 * p.cache_read_per_m
        + cache_write as f64 * p.cache_write_per_m
        + output as f64 * p.output_per_m)
        / 1_000_000.0
}
