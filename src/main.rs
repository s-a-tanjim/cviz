mod analysis;
mod cli_render;
mod demo;
mod history;
mod insights;
mod model;
mod parsers;
mod proxy;
mod proxy_edits;
mod tokenizer;
mod tui;
mod usage;
mod watcher;

use crate::analysis::{build_timeline, build_token_tree, compute_budget, diff_turns, lint_session};
use crate::cli_render::{
    RenderOpts, render_diff, render_inspect, render_lint, render_sessions, render_summary,
    render_timeline, render_tree, render_usage,
};
use crate::demo::build_demo_session;
use crate::model::{BlockCategory, Session};
use crate::parsers::discovery::discover_local_sessions;
use crate::parsers::{InputFormat, parse_bytes, parse_file};
use crate::proxy::{ProxyConfig, UpstreamMode, default_capture_file_path, spawn_proxy};
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::io::{IsTerminal, Read, Write};
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "cviz",
    version,
    about = "Visualize, inspect, lint, diff, and proxy LLM agent context windows",
    long_about = "A Rust CLI + interactive Ratatui TUI to inspect what lives inside any LLM agent's context window.\n\
                  Supports Claude Code, Codex CLI, Gemini CLI, Antigravity, OpenCode, raw Anthropic/OpenAI/Gemini API JSON, and a live transparent HTTP proxy."
)]
struct Cli {
    /// Path to a context JSON/JSONL file, `-` for stdin, or omit to start on the Home screen
    #[arg(value_name = "INPUT")]
    input: Option<PathBuf>,

    /// Load the built-in realistic 7-turn demo session
    #[arg(long, global = true)]
    demo: bool,

    /// Input parser format (defaults to auto-detection)
    #[arg(long, value_enum, default_value_t = InputFormat::Auto, global = true)]
    format: InputFormat,

    /// Override model context window limit (in tokens)
    #[arg(long, global = true)]
    limit: Option<usize>,

    /// Inspect a specific 1-based turn index (defaults to latest turn)
    #[arg(short = 't', long, global = true)]
    turn: Option<usize>,

    /// Output structured JSON instead of rendered terminal UI
    #[arg(long, global = true)]
    json: bool,

    /// Disable ANSI terminal colors
    #[arg(long, global = true)]
    no_color: bool,

    /// Layout of the interactive TUI [env: CVIZ_UI] [default: next]
    #[arg(long, value_enum, global = true)]
    ui: Option<tui::Ui>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Print budget bar, 100-cell waffle grid, category table, heavy hitters, and alerts
    Summary(InputArg),

    /// Print a dust/ncdu-style hierarchical token breakdown tree
    Tree {
        #[command(flatten)]
        src: InputArg,
        /// Maximum tree depth (1=categories, 2=groups, 3=individual blocks)
        #[arg(long, default_value_t = 3)]
        depth: usize,
        /// Hide nodes smaller than this many tokens
        #[arg(long, default_value_t = 0)]
        min_tokens: usize,
    },

    /// Print turn-by-turn stacked waterfall chart of context growth, caching, and compaction
    Timeline(InputArg),

    /// Print chronological or size-sorted block stream with cache prefix boundary
    Inspect {
        #[command(flatten)]
        src: InputArg,
        /// Filter by category
        #[arg(long, value_enum)]
        category: Option<CategoryArg>,
        /// Filter blocks containing text (case-insensitive)
        #[arg(long)]
        search: Option<String>,
        /// Minimum token count to display
        #[arg(long, default_value_t = 0)]
        min_tokens: usize,
        /// Sort largest blocks first instead of chronological order
        #[arg(long)]
        sort_size: bool,
        /// Include a one-line content preview under each block
        #[arg(long)]
        preview: bool,
    },

    /// Run context health linter (duplicates, dead tool schemas, cache busters, oversized outputs)
    Lint(InputArg),

    /// Compare two turns to see added, evicted/compacted, and cache-busting mutated blocks
    Diff {
        #[command(flatten)]
        src: InputArg,
        /// Baseline 1-based turn (defaults to latest - 1)
        #[arg(long)]
        from: Option<usize>,
        /// Target 1-based turn (defaults to latest)
        #[arg(long)]
        to: Option<usize>,
    },

    /// Launch the full interactive Ratatui TUI dashboard
    Tui(InputArg),

    /// Live-watch a session log file in the interactive TUI as an agent writes to it
    Watch {
        /// Path to the live agent JSONL/JSON transcript file
        file: PathBuf,
    },

    /// Start a transparent local HTTP proxy to inspect any agent's exact LLM API traffic live
    Proxy {
        /// Local listen port
        #[arg(short, long, default_value_t = 8787)]
        port: u16,
        /// Local bind host
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// Upstream target: auto, anthropic, openai, gemini, or custom base URL (e.g. https://openrouter.ai/api)
        #[arg(short, long, default_value = "auto")]
        upstream: String,
        /// File path to append JSONL proxy captures (defaults to ~/.local/share/cviz/captures/)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Launch live interactive TUI attached to the proxy
        #[arg(long)]
        tui: bool,
    },

    /// Discover local agent sessions (Claude Code, Codex, Gemini CLI, Antigravity, OpenCode, Proxy)
    Sessions {
        /// Maximum sessions to list
        #[arg(short = 'n', long, default_value_t = 25)]
        max: usize,
    },

    /// Show token usage and estimated cost across all local agent sessions
    Usage {
        /// Only count the last N calendar days (0 = all time)
        #[arg(long, default_value_t = 30)]
        days: u32,
        /// Count all recorded history (same as `--days 0`)
        #[arg(long, conflicts_with = "days")]
        all_time: bool,
        /// Only count the current directory's project
        #[arg(long)]
        here: bool,
    },
}

#[derive(Args, Debug, Clone)]
struct InputArg {
    /// Path to a context JSON/JSONL file, or `-` for stdin
    #[arg(value_name = "INPUT")]
    input: Option<PathBuf>,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
enum CategoryArg {
    System,
    ToolDefs,
    User,
    Assistant,
    Thinking,
    ToolCall,
    ToolResult,
    Attachment,
    Unitemised,
    Other,
}

impl From<CategoryArg> for BlockCategory {
    fn from(c: CategoryArg) -> Self {
        match c {
            CategoryArg::System => BlockCategory::System,
            CategoryArg::ToolDefs => BlockCategory::ToolDefs,
            CategoryArg::User => BlockCategory::User,
            CategoryArg::Assistant => BlockCategory::Assistant,
            CategoryArg::Thinking => BlockCategory::Thinking,
            CategoryArg::ToolCall => BlockCategory::ToolCall,
            CategoryArg::ToolResult => BlockCategory::ToolResult,
            CategoryArg::Attachment => BlockCategory::Attachment,
            CategoryArg::Unitemised => BlockCategory::Unitemised,
            CategoryArg::Other => BlockCategory::Other,
        }
    }
}

/// The flag wins over the environment.
fn choose_ui(flag: Option<tui::Ui>, env: Option<String>) -> Result<tui::Ui> {
    match (flag, env.as_deref()) {
        (Some(ui), _) => Ok(ui),
        (None, None | Some("")) => Ok(tui::Ui::default()),
        (None, Some(name)) => tui::Ui::from_str(name, true)
            .map_err(|_| anyhow::anyhow!("CVIZ_UI must be `classic` or `next`, not `{name}`")),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let opts = RenderOpts::detect(cli.no_color);
    let load_options = tui::LoadOptions {
        limit: cli.limit,
        turn: cli.turn,
        format: cli.format,
    };

    match cli.command {
        Some(Commands::Sessions { max }) => {
            let discovered = discover_local_sessions(max);
            if cli.json {
                print_json(&discovered)?;
            } else {
                print_out(&render_sessions(&discovered, opts))?;
            }
            return Ok(());
        }

        Some(Commands::Usage {
            days,
            all_time,
            here,
        }) => {
            if cli.demo {
                bail!("`usage` counts your own sessions; there is no demo data for it");
            }
            let stats = usage_stats(if all_time { 0 } else { days }, here)?;
            if cli.json {
                print_json(&stats)?;
            } else {
                print_out(&render_usage(&stats, opts))?;
            }
            return Ok(());
        }

        Some(Commands::Proxy {
            port,
            host,
            upstream,
            output,
            tui: launch_tui,
        }) => {
            let addr: SocketAddr = format!("{host}:{port}")
                .parse()
                .with_context(|| format!("invalid bind address {host}:{port}"))?;
            let capture_path = output.unwrap_or_else(default_capture_file_path);
            let cfg = ProxyConfig {
                bind_addr: addr,
                upstream: UpstreamMode::parse(&upstream),
                capture_path: capture_path.clone(),
                log_to_stderr: !launch_tui,
            };

            let edits = launch_tui.then(proxy_edits::ProxyEdits::default);
            let (rx, bound) = spawn_proxy(cfg, edits.clone()).await?;
            let initial = rx.borrow().clone();

            if launch_tui {
                tui::run_tui(tui::Launch {
                    session: Some(initial),
                    live: Some((rx, bound.to_string())),
                    ui: choose_ui(cli.ui, std::env::var("CVIZ_UI").ok())?,
                    options: load_options,
                    edits,
                    ..Default::default()
                })
                .await?;
            } else {
                eprintln!("cviz proxy listening on http://{bound}");
                eprintln!("Upstream mode : {upstream}");
                eprintln!("Capture log   : {}", capture_path.display());
                eprintln!("Usage:");
                eprintln!("  ANTHROPIC_BASE_URL=http://{bound} claude");
                eprintln!("  OPENAI_BASE_URL=http://{bound}/v1 codex");
                eprintln!("  GEMINI_API_BASE_URL=http://{bound} gemini");
                eprintln!("Press Ctrl+C to stop (add `--tui` to watch live in TUI).");
                tokio::signal::ctrl_c().await?;
            }
            return Ok(());
        }

        Some(Commands::Watch { file }) => {
            let mut initial = parse_file(&file, cli.format)?;
            if let Some(lim) = cli.limit {
                initial.context_limit = lim;
            }
            tui::run_tui(tui::Launch {
                session: Some(initial),
                watch: true,
                ui: choose_ui(cli.ui, std::env::var("CVIZ_UI").ok())?,
                options: load_options,
                ..Default::default()
            })
            .await?;
            return Ok(());
        }

        Some(Commands::Summary(src)) => {
            let session =
                resolve_session(src.input.or(cli.input), cli.demo, cli.format, cli.limit)?;
            let turn = select_turn(&session, cli.turn)?;
            if cli.json {
                let budget = compute_budget(&session, turn);
                print_json(&budget)?;
            } else {
                print_out(&render_summary(&session, turn, opts))?;
            }
        }

        Some(Commands::Tree {
            src,
            depth,
            min_tokens,
        }) => {
            let session =
                resolve_session(src.input.or(cli.input), cli.demo, cli.format, cli.limit)?;
            let turn = select_turn(&session, cli.turn)?;
            if cli.json {
                let tree = build_token_tree(&session, turn);
                print_json(&tree)?;
            } else {
                print_out(&render_tree(&session, turn, depth, min_tokens, opts))?;
            }
        }

        Some(Commands::Timeline(src)) => {
            let session =
                resolve_session(src.input.or(cli.input), cli.demo, cli.format, cli.limit)?;
            if cli.json {
                let tl = build_timeline(&session);
                print_json(&tl)?;
            } else {
                print_out(&render_timeline(&session, opts))?;
            }
        }

        Some(Commands::Inspect {
            src,
            category,
            search,
            min_tokens,
            sort_size,
            preview,
        }) => {
            let session =
                resolve_session(src.input.or(cli.input), cli.demo, cli.format, cli.limit)?;
            let turn = select_turn(&session, cli.turn)?;
            if cli.json {
                print_json(&turn.blocks)?;
            } else {
                print_out(&render_inspect(
                    &session,
                    turn,
                    category.map(Into::into),
                    search.as_deref(),
                    min_tokens,
                    sort_size,
                    preview,
                    opts,
                ))?;
            }
        }

        Some(Commands::Lint(src)) => {
            let session =
                resolve_session(src.input.or(cli.input), cli.demo, cli.format, cli.limit)?;
            let turn = select_turn(&session, cli.turn)?;
            if cli.json {
                let rep = lint_session(&session, turn);
                print_json(&rep)?;
            } else {
                print_out(&render_lint(&session, turn, opts))?;
            }
        }

        Some(Commands::Diff { src, from, to }) => {
            let session =
                resolve_session(src.input.or(cli.input), cli.demo, cli.format, cli.limit)?;
            let to_turn = select_turn(&session, to.or(cli.turn))?;
            let from_idx = from.unwrap_or_else(|| to_turn.index.saturating_sub(1).max(1));
            let from_turn = session.turn(from_idx).with_context(|| {
                format!(
                    "turn {from_idx} out of range (1..={})",
                    session.turn_count()
                )
            })?;
            if cli.json {
                let d = diff_turns(from_turn, to_turn);
                print_json(&d)?;
            } else {
                print_out(&render_diff(from_turn, to_turn, opts))?;
            }
        }

        Some(Commands::Tui(src)) => {
            let input_opt = src.input.or(cli.input);
            let has_input = input_opt.is_some() || cli.demo || !std::io::stdin().is_terminal();
            let session = has_input
                .then(|| resolve_session(input_opt, cli.demo, cli.format, cli.limit))
                .transpose()?;
            tui::run_tui(tui::Launch {
                session,
                ui: choose_ui(cli.ui, std::env::var("CVIZ_UI").ok())?,
                options: load_options,
                ..Default::default()
            })
            .await?;
        }

        None => {
            // Smart default:
            // - If `--json` or stdout is NOT a TTY (piped), print static summary.
            // - Otherwise launch the interactive TUI!
            let stdin_piped = !std::io::stdin().is_terminal();
            let stdout_tty = std::io::stdout().is_terminal();

            if cli.json || !stdout_tty {
                let session = resolve_session(cli.input, cli.demo, cli.format, cli.limit)?;
                let turn = select_turn(&session, cli.turn)?;
                if cli.json {
                    print_json(&session)?;
                } else {
                    print_out(&render_summary(&session, turn, opts))?;
                }
            } else {
                // Without any input, start on Home.
                let has_input = cli.input.is_some() || cli.demo || stdin_piped;
                let session = has_input
                    .then(|| resolve_session(cli.input, cli.demo, cli.format, cli.limit))
                    .transpose()?;
                tui::run_tui(tui::Launch {
                    session,
                    ui: choose_ui(cli.ui, std::env::var("CVIZ_UI").ok())?,
                    options: load_options,
                    ..Default::default()
                })
                .await?;
            }
        }
    }

    Ok(())
}

/// Write to stdout. A reader that has seen enough, like `head`, ends the program quietly.
fn print_out(text: &str) -> Result<()> {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(0),
        result => result.context("cannot write to stdout"),
    }
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    print_out(&(serde_json::to_string_pretty(value)? + "\n"))
}

/// Refresh the usage index (progress on stderr) and aggregate it.
fn usage_stats(days: u32, here: bool) -> Result<usage::stats::UsageStats> {
    use usage::stats::{DateRange, Scope, StatsFilter, aggregate};

    let roots = usage::roots::SessionRoots::detect().context("cannot find the home directory")?;
    let show_progress = std::io::stderr().is_terminal();
    let sessions = usage::index::build_index(&roots, usage::index::cache_file(), |done, total| {
        if show_progress {
            eprint!("\r\x1b[2KScanning sessions {done}/{total}");
        }
    });
    if show_progress {
        eprint!("\r\x1b[2K");
    }

    let scope = if here {
        let cwd = std::env::current_dir().context("cannot read the current directory")?;
        Scope::Project(usage::project::project_for_dir(
            &sessions,
            &cwd,
            &roots.home,
        ))
    } else {
        Scope::All
    };
    let range = match days {
        0 => DateRange::AllTime,
        n => DateRange::LastDays(n),
    };
    let today = chrono::Local::now().date_naive();
    Ok(aggregate(&sessions, &StatsFilter { scope, range }, today))
}

fn resolve_session(
    input: Option<PathBuf>,
    demo: bool,
    format: InputFormat,
    limit_override: Option<usize>,
) -> Result<Session> {
    let mut session = if demo {
        build_demo_session()
    } else if let Some(path) = input {
        if path.as_os_str() == "-" {
            read_stdin_session(format)?
        } else {
            parse_file(&path, format)?
        }
    } else if !std::io::stdin().is_terminal() {
        read_stdin_session(format)?
    } else {
        bail!(
            "no input provided. Pass a file path, pipe JSON to stdin, use `--demo`, or run `cviz sessions` / `cviz tui`."
        );
    };

    if let Some(lim) = limit_override {
        session.context_limit = lim;
    }
    Ok(session)
}

fn read_stdin_session(format: InputFormat) -> Result<Session> {
    let mut buf = Vec::new();
    std::io::stdin()
        .read_to_end(&mut buf)
        .context("failed reading stdin")?;
    parse_bytes(&buf, "stdin", None, format)
}

fn select_turn(session: &Session, turn_opt: Option<usize>) -> Result<&crate::model::Turn> {
    if session.turns.is_empty() {
        bail!("session contains no turns");
    }
    match turn_opt {
        Some(idx) => session
            .turn(idx)
            .with_context(|| format!("turn {idx} out of range (1..={})", session.turn_count())),
        None => Ok(session.latest_turn().expect("non-empty turns")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{DiffKind, build_waffle_grid, diff_turns, lint_session};
    use crate::parsers::parse_bytes;

    #[test]
    fn demo_session_triggers_all_analytics() {
        let sess = build_demo_session();
        assert_eq!(sess.turns.len(), 7);

        // Turn 4 has cache buster, duplicate Cargo.lock read, and huge Bash trace
        let t4 = sess.turn(4).unwrap();
        let lint4 = lint_session(&sess, t4);
        let rules: Vec<&str> = lint4.findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(
            rules.contains(&"cache-buster"),
            "expected cache-buster in {rules:?}"
        );
        assert!(
            rules.contains(&"duplicate-file-read"),
            "expected duplicate-file-read in {rules:?}"
        );
        assert!(
            rules.contains(&"dead-tool-schemas"),
            "expected dead-tool-schemas in {rules:?}"
        );
        assert!(
            rules.contains(&"oversized-block"),
            "expected oversized-block in {rules:?}"
        );

        // Turn 6 is compaction!
        let t6 = sess.turn(6).unwrap();
        assert!(t6.compaction.is_some(), "expected compaction on turn 6");
        assert!(t6.delta_tokens < -50_000);

        // Waffle grid always sums to requested size
        let budget = compute_budget(&sess, t4);
        assert_eq!(build_waffle_grid(&budget, 100).len(), 100);
        assert_eq!(build_waffle_grid(&budget, 200).len(), 200);

        // Turn 3 -> Turn 4 diff detects mutated prefix block as cache buster
        let diff = diff_turns(sess.turn(3).unwrap(), t4);
        assert!(
            diff.entries
                .iter()
                .any(|e| e.kind == DiffKind::Mutated && e.cache_buster)
        );
    }

    #[test]
    fn parse_anthropic_messages_api() {
        let payload = r#"{
            "model": "claude-sonnet-4-20250514",
            "system": [{"type": "text", "text": "You are a helpful coding agent.", "cache_control": {"type": "ephemeral"}}],
            "tools": [{"name": "mcp__github__get_issue", "description": "Get issue", "input_schema": {"type": "object"}}],
            "messages": [
                {"role": "user", "content": "Read src/main.rs"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "Let me read the file."},
                    {"type": "tool_use", "id": "tu_1", "name": "Read", "input": {"file_path": "src/main.rs"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "tu_1", "content": "fn main() { println!(\"hi\"); }"}
                ]}
            ]
        }"#;
        let sess = parse_bytes(payload.as_bytes(), "test", None, InputFormat::Auto).unwrap();
        assert_eq!(sess.source, crate::model::SourceKind::AnthropicApi);
        let t = sess.latest_turn().unwrap();
        assert!(t.blocks.iter().any(|b| b.category == BlockCategory::System));
        assert!(
            t.blocks
                .iter()
                .any(|b| b.category == BlockCategory::ToolDefs
                    && b.source_group.as_deref() == Some("mcp:github"))
        );
        assert!(
            t.blocks
                .iter()
                .any(|b| b.category == BlockCategory::Thinking)
        );
        assert!(
            t.blocks
                .iter()
                .any(|b| b.category == BlockCategory::ToolResult
                    && b.file_path.as_deref() == Some("src/main.rs"))
        );
    }

    #[test]
    fn parse_openai_chat_and_responses_api() {
        let chat = r#"{
            "model": "gpt-4o",
            "tools": [{"type": "function", "function": {"name": "read_file", "parameters": {"type": "object"}}}],
            "messages": [
                {"role": "developer", "content": "Be concise."},
                {"role": "user", "content": "Inspect Cargo.toml"},
                {"role": "assistant", "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"Cargo.toml\"}"}}]},
                {"role": "tool", "tool_call_id": "c1", "content": "[package]\nname = \"demo\""}
            ]
        }"#;
        let sess = parse_bytes(chat.as_bytes(), "chat", None, InputFormat::Auto).unwrap();
        assert_eq!(sess.source, crate::model::SourceKind::OpenAiApi);
        let t = sess.latest_turn().unwrap();
        assert!(
            t.blocks
                .iter()
                .any(|b| b.category == BlockCategory::ToolResult
                    && b.file_path.as_deref() == Some("Cargo.toml"))
        );

        let responses = r#"{
            "model": "gpt-5",
            "instructions": "You are Codex.",
            "input": [
                {"type": "message", "role": "user", "content": "Run tests"},
                {"type": "function_call", "call_id": "fc1", "name": "shell", "arguments": "{\"command\":\"cargo test\"}"},
                {"type": "function_call_output", "call_id": "fc1", "output": "ok. 12 passed"}
            ]
        }"#;
        let sess2 = parse_bytes(responses.as_bytes(), "resp", None, InputFormat::Auto).unwrap();
        assert_eq!(sess2.context_limit, 400_000);
        assert_eq!(sess2.latest_turn().unwrap().blocks.len(), 4);
    }

    #[test]
    fn parse_gemini_api_and_claude_code_and_codex_jsonl() {
        let gemini = r#"{
            "systemInstruction": {"parts": [{"text": "System instructions"}]},
            "tools": [{"functionDeclarations": [{"name": "search_files", "description": "Find files"}]}],
            "contents": [
                {"role": "user", "parts": [{"text": "Find main.rs"}]},
                {"role": "model", "parts": [{"thought": true, "text": "Searching..."}, {"functionCall": {"name": "search_files", "args": {"path": "src"}}}]},
                {"role": "user", "parts": [{"functionResponse": {"name": "search_files", "response": {"files": ["src/main.rs"]}}}]}
            ]
        }"#;
        let gs = parse_bytes(gemini.as_bytes(), "gem", None, InputFormat::Auto).unwrap();
        assert_eq!(gs.source, crate::model::SourceKind::GeminiApi);
        assert_eq!(gs.context_limit, 1_000_000);

        let claude_jsonl = concat!(
            r#"{"type":"user","sessionId":"s1","uuid":"u1","message":{"role":"user","content":"Hello"}}"#,
            "\n",
            r#"{"type":"assistant","sessionId":"s1","uuid":"u2","message":{"role":"assistant","model":"claude-sonnet-4","content":[{"type":"text","text":"Hi!"}],"usage":{"input_tokens":500,"cache_read_input_tokens":4000,"output_tokens":20}}}"#,
            "\n",
            r#"{"type":"summary","summary":"Compacted history"}"#,
            "\n",
            r#"{"type":"user","sessionId":"s1","uuid":"u3","message":{"role":"user","content":"Next?"}}"#,
            "\n",
            r#"{"type":"assistant","sessionId":"s1","uuid":"u4","message":{"role":"assistant","model":"claude-sonnet-4","content":[{"type":"text","text":"Done!"}],"usage":{"input_tokens":200,"cache_read_input_tokens":1000,"output_tokens":15}}}"#
        );
        let cs = parse_bytes(claude_jsonl.as_bytes(), "cc", None, InputFormat::Auto).unwrap();
        assert_eq!(cs.source, crate::model::SourceKind::ClaudeCode);
        assert_eq!(cs.turns.len(), 2);

        let codex_jsonl = concat!(
            r#"{"type":"session_meta","payload":{"id":"cx1","model":"gpt-5-codex","instructions":"Be accurate"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":"Check Cargo.toml"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"function_call","call_id":"k1","name":"read_file","arguments":"{\"path\":\"Cargo.toml\"}"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"k1","output":"[package]"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":1200,"cached_input_tokens":900,"output_tokens":80}}}}"#
        );
        let cxs = parse_bytes(codex_jsonl.as_bytes(), "codex", None, InputFormat::Auto).unwrap();
        assert_eq!(cxs.source, crate::model::SourceKind::Codex);
        assert_eq!(cxs.turns.len(), 1);
    }

    #[test]
    fn tui_renders_all_five_tabs_and_modals_without_panicking() {
        use crate::tui::app::{ActiveTab, App};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let sess = build_demo_session();
        let mut app = App::new(sess, Some("127.0.0.1:8787".to_string()), Some(4));

        for (w, h) in [(120, 36), (80, 24), (160, 48), (200, 60), (20, 6), (3, 2)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();

            for tab in ActiveTab::ALL {
                app.tab = tab;
                terminal
                    .draw(|f| crate::tui::ui::draw(f, &mut app))
                    .unwrap();
            }
            app.show_help = true;
            terminal
                .draw(|f| crate::tui::ui::draw(f, &mut app))
                .unwrap();
            app.show_help = false;
            app.start_loading("/no/such/file".into(), "a session");
            terminal
                .draw(|f| crate::tui::ui::draw(f, &mut app))
                .unwrap();
            app.loading = None;
            app.tab = ActiveTab::Inspector;
            app.open_filter_picker();
            terminal
                .draw(|f| crate::tui::ui::draw(f, &mut app))
                .unwrap();
            app.filter_picker = None;
        }
    }

    #[test]
    fn tui_mouse_clicks_and_scroll_work_across_all_views() {
        use crate::tui::app::{
            ActiveTab, App, ClickAction, InspectorFilter, LintDiffFocus, OverviewFocus,
        };
        use crate::tui::handle_mouse;
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };
        let scroll = |col: u16, row: u16, down: bool| MouseEvent {
            kind: if down {
                MouseEventKind::ScrollDown
            } else {
                MouseEventKind::ScrollUp
            },
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };

        let find_btn = |app: &App, target: ClickAction| {
            app.hit_map
                .buttons
                .iter()
                .find(|(_, a)| *a == target)
                .map(|(r, _)| *r)
                .unwrap_or_else(|| panic!("missing hitbox for {target:?}"))
        };

        let read_rect_text = |term: &Terminal<TestBackend>, r: ratatui::layout::Rect| -> String {
            let buf = term.backend().buffer();
            let mut s = String::new();
            for x in r.x..r.x + r.width {
                s.push_str(buf[(x, r.y)].symbol());
            }
            s
        };

        let mut sess = build_demo_session();
        // Give the preview something to scroll
        sess.turns[3].blocks[2].content = "line\n".repeat(200).into();
        let mut app = App::new(sess, Some("127.0.0.1:8787".to_string()), Some(4));
        let mut terminal = Terminal::new(TestBackend::new(130, 38)).unwrap();

        // Draw Overview and verify top-bar tab pills match rendered cells and switch tabs
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();
        for tab in ActiveTab::ALL {
            let rect = find_btn(&app, ClickAction::SwitchTab(tab));
            let rendered = read_rect_text(&terminal, rect);
            assert!(
                rendered.contains(tab.short_label()),
                "expected {:?} at {rect:?}, got {rendered:?}",
                tab.short_label()
            );
            handle_mouse(&mut app, click(rect.x + 1, rect.y));
            assert_eq!(app.tab, tab);
            terminal
                .draw(|f| crate::tui::ui::draw(f, &mut app))
                .unwrap();
        }

        // Verify the turn stepper in top bar
        let prev_btn = find_btn(&app, ClickAction::PrevTurn);
        let next_btn = find_btn(&app, ClickAction::NextTurn);
        assert_eq!(app.active_turn_idx, 3);
        handle_mouse(&mut app, click(prev_btn.x + 1, prev_btn.y));
        assert_eq!(app.active_turn_idx, 2);
        handle_mouse(&mut app, click(next_btn.x + 1, next_btn.y));
        assert_eq!(app.active_turn_idx, 3);

        // Overview: verify border toggle button aligns with buffer, click Braille graph, click & 2x-click Heavy Hitters
        app.tab = ActiveTab::Overview;
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();

        let waffle_btn = find_btn(&app, ClickAction::OverviewToggleWaffle);
        let rendered_waffle = read_rect_text(&terminal, waffle_btn);
        assert!(
            rendered_waffle.trim() == "w waffle",
            "expected 'w waffle' at {waffle_btn:?}, got {rendered_waffle:?}"
        );
        assert!(app.overview_show_waffle);
        handle_mouse(&mut app, click(waffle_btn.x + 1, waffle_btn.y));
        assert!(!app.overview_show_waffle);
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();

        // Click right edge of Braille trajectory graph -> scrubs to last turn
        let graph_rect = app.hit_map.graph_area.expect("braille graph hitbox");
        handle_mouse(
            &mut app,
            click(graph_rect.x + graph_rect.width - 1, graph_rect.y + 1),
        );
        assert_eq!(app.active_turn_idx, app.session.turns.len() - 1);

        // Return to turn 4 and test Heavy Hitters single-click select + double-click jump to Inspector
        app.set_turn(3);
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();
        let heavy_rect = app.hit_map.overview_heavy_list.unwrap();
        let expected_blk = app.overview_order()[1];
        handle_mouse(&mut app, click(heavy_rect.x + 4, heavy_rect.y + 1));
        assert_eq!(app.overview_focus, OverviewFocus::HeavyHitters);
        assert_eq!(app.overview_heavy_selected, 1);
        assert_eq!(app.tab, ActiveTab::Overview);
        handle_mouse(&mut app, click(heavy_rect.x + 4, heavy_rect.y + 1));
        assert_eq!(app.tab, ActiveTab::Inspector);
        assert_eq!(app.selected_block(), Some(expected_blk));

        // Overview: double-click on Category row filters Inspector by that category
        app.tab = ActiveTab::Overview;
        app.last_click = None;
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();
        let cat_rect = app.hit_map.overview_cat_list.unwrap();
        let first_cat = app.budget().unwrap().categories[0].category;
        handle_mouse(&mut app, click(cat_rect.x + 2, cat_rect.y));
        assert_eq!(app.overview_focus, OverviewFocus::Categories);
        handle_mouse(&mut app, click(cat_rect.x + 2, cat_rect.y));
        assert_eq!(app.tab, ActiveTab::Inspector);
        assert_eq!(
            app.inspector_filter,
            InspectorFilter::from_category(first_cat)
        );

        // Inspector: click Filter, Sort, block row, and scroll preview independently
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();
        let filter_btn = find_btn(&app, ClickAction::InspectorOpenFilter);
        let rendered_filter = read_rect_text(&terminal, filter_btn);
        assert!(
            rendered_filter.trim().starts_with("f "),
            "expected 'f ...' at {filter_btn:?}, got {rendered_filter:?}"
        );
        handle_mouse(&mut app, click(filter_btn.x + 1, filter_btn.y));
        assert!(app.filter_picker.is_some());
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();
        // One click on a row of the popup applies that filter
        let filter_list = app.hit_map.filter_list.unwrap();
        let errors_row = InspectorFilter::ALL
            .iter()
            .position(|f| *f == InspectorFilter::Errors)
            .unwrap() as u16;
        handle_mouse(
            &mut app,
            click(filter_list.x + 2, filter_list.y + errors_row),
        );
        assert_eq!(app.inspector_filter, InspectorFilter::Errors);
        assert!(app.filter_picker.is_none());

        let sort_btn = find_btn(&app, ClickAction::InspectorToggleSort);
        let was_sort_size = app.inspector_sort_by_size;
        handle_mouse(&mut app, click(sort_btn.x + 1, sort_btn.y));
        assert_ne!(app.inspector_sort_by_size, was_sort_size);
        app.inspector_sort_by_size = false;
        app.inspector_filter = InspectorFilter::All;
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();

        let insp_list = app.hit_map.inspector_list.unwrap();
        let insp_preview = app.hit_map.inspector_preview.unwrap();
        // Rows below the optional cache boundary divider are drawn one line lower
        let target_block = 2usize;
        let view = app.inspector_view();
        handle_mouse(
            &mut app,
            click(
                insp_list.x + 3,
                insp_list.y + view.visual_row(target_block) as u16,
            ),
        );
        assert_eq!(app.inspector_selected, target_block);
        handle_mouse(
            &mut app,
            scroll(insp_preview.x + 2, insp_preview.y + 2, true),
        );
        assert_eq!(app.inspector_scroll, 3);
        assert_eq!(app.inspector_selected, target_block); // preview scroll did not move block selection!

        // Lint & Diff: click Diff pane focuses Diff and clicks the earlier baseline
        app.tab = ActiveTab::LintDiff;
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();
        assert_eq!(app.lint_diff_focus, LintDiffFocus::Lint);
        let diff_list = app.hit_map.diff_list.unwrap();
        handle_mouse(&mut app, click(diff_list.x + 3, diff_list.y));
        assert_eq!(app.lint_diff_focus, LintDiffFocus::Diff);
        let base_prev = find_btn(&app, ClickAction::DiffFromPrev);
        let old_base = app.diff_from_turn_idx;
        handle_mouse(&mut app, click(base_prev.x + 1, base_prev.y));
        assert_eq!(app.diff_from_turn_idx, old_base.saturating_sub(1));

        // Help modal opens on ? click and closes on outside click
        let help_btn = find_btn(&app, ClickAction::ToggleHelp);
        handle_mouse(&mut app, click(help_btn.x + 1, help_btn.y));
        assert!(app.show_help);
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();
        handle_mouse(&mut app, click(0, 0));
        assert!(!app.show_help);

        // Popups close on their button too
        app.toggle_help();
        terminal
            .draw(|f| crate::tui::ui::draw(f, &mut app))
            .unwrap();
        let close_btn = find_btn(&app, ClickAction::CloseModal);
        handle_mouse(&mut app, click(close_btn.x + 1, close_btn.y));
        assert!(!app.show_help);
    }

    #[tokio::test]
    async fn live_proxy_forwards_streams_and_writes_capture_jsonl() {
        use axum::Router;
        use axum::routing::post;

        // Spawn mock Anthropic upstream
        let mock_app = Router::new().route(
            "/v1/messages",
            post(
                |axum::Json(received): axum::Json<serde_json::Value>| async move {
                    axum::Json(serde_json::json!({
                        "id": "msg_test",
                        "received": received,
                        "type": "message",
                        "role": "assistant",
                        "model": "claude-sonnet-4",
                        "content": [{"type": "text", "text": "Hello from mock upstream"}],
                        "usage": {
                            "input_tokens": 120,
                            "cache_read_input_tokens": 80,
                            "cache_creation_input_tokens": 0,
                            "output_tokens": 25
                        }
                    }))
                },
            ),
        );
        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_addr = mock_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let cap_path = tmp.path().join("capture.jsonl");
        let cfg = ProxyConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            upstream: UpstreamMode::Fixed(format!("http://{mock_addr}")),
            capture_path: cap_path.clone(),
            log_to_stderr: false,
        };
        let edits = proxy_edits::ProxyEdits::default();
        let (mut rx, proxy_addr) = spawn_proxy(cfg, Some(edits.clone())).await.unwrap();

        let client = reqwest::Client::new();
        let request = serde_json::json!({
            "model": "claude-sonnet-4",
            "system": "You are concise.",
            "messages": [
                {"role":"user", "content":"Inspect the file"},
                {"role":"assistant", "content":[{"type":"tool_use","id":"read-1","name":"read","input":{}}]},
                {"role":"user", "content":[{"type":"tool_result","tool_use_id":"read-1","content":"long output"}]}
            ]
        });
        let send = || {
            client
                .post(format!("http://{proxy_addr}/v1/messages"))
                .header("anthropic-version", "2023-06-01")
                .json(&request)
                .send()
        };
        let resp = send().await.unwrap();
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(body["id"], "msg_test");

        // Wait briefly for stream completion hook to record usage & flush capture JSONL
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let _ = rx.changed().await;
        let live_sess = rx.borrow().clone();
        assert_eq!(live_sess.turns.len(), 1);
        assert_eq!(
            live_sess.turns[0].usage.as_ref().unwrap().cache_read_tokens,
            80
        );

        assert_eq!(body["received"], request);
        let mut app = tui::app::App::new(live_sess, Some(proxy_addr.to_string()), None);
        app.proxy_edits = Some(edits);
        app.jump_to_category_in_inspector(BlockCategory::ToolResult);
        app.open_editor(true);
        app.editor_key(crossterm::event::KeyCode::Enter.into());
        let next: serde_json::Value = send().await.unwrap().json().await.unwrap();
        let mut expected = request.clone();
        expected["messages"][2]["content"][0]["content"] = serde_json::json!("[output removed]");
        assert_eq!(next["received"], expected);

        // Verify both the original and the effective second request replay correctly.
        let replayed = parse_file(&cap_path, InputFormat::Auto).unwrap();
        assert_eq!(replayed.source, crate::model::SourceKind::ProxyCapture);
        assert_eq!(replayed.turns.len(), 2);
        assert_eq!(
            replayed.turns[0].blocks.last().unwrap().content,
            "long output"
        );
        assert_eq!(
            replayed.turns[1].blocks.last().unwrap().content,
            "[output removed]"
        );
    }
}
