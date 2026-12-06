# cviz

A Rust CLI and interactive Ratatui TUI for visualizing, inspecting, linting, diffing, and live-proxying LLM agent context windows.

## Features

- **5 Visualizations (Static CLI & Interactive TUI)**
  1. **Overview & Waffle Grid** — Stacked budget bar, 100/200-cell proportional waffle grid, per-category token breakdown, estimated turn cost, heavy hitters, and alerts.
  2. **Token Tree (`dust`/`ncdu` style)** — Hierarchical drill-down (`Category → Tool/MCP Server → Individual Block`) with inline proportional bars and duplicate/unused badges.
  3. **Turn-by-Turn Waterfall Timeline** — Stacked growth bars across turns showing spikes, prompt cache hit ratios, cache-busting mutations, and compaction drops.
  4. **Split-Pane Chronological Stream Inspector** — Ordered block stream with explicit `⚡ PROMPT CACHE BOUNDARY` divider, search (`/`), filters (`f`), size/order sorting (`o`), and scrollable content preview.
  5. **Context Health Linter & Turn Diff** — Detects duplicate file reads, unused MCP tool schemas, oversized outputs, cache-busting prefix mutations, error retry loops, and context saturation; diffs any two turns (`+` added, `-` compacted/removed, `~` mutated).
- **All Agent & API Formats Supported**
  - **Local transcripts (auto-discovered):** Claude Code (`~/.claude/projects`), Codex CLI (`~/.codex/sessions`), Gemini CLI (`~/.gemini/tmp`), Antigravity (`~/.gemini/antigravity/brain`), OpenCode, and `cviz` proxy captures.
  - **Raw API payloads (file or stdin):** Anthropic Messages API, OpenAI Chat Completions & Responses API, Google Gemini `generateContent`, and generic JSON/JSONL.
  - **Live Transparent HTTP Proxy:** Intercepts real-time streaming requests/responses (`ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`, `GEMINI_API_BASE_URL`, or custom upstreams) with zero streaming delay and records JSONL captures.

## Quick Start

```bash
# Build release binary
cargo build --release

# Explore every view immediately with the built-in 7-turn demo session
cargo run -- --demo

# Static CLI views (pipe-friendly, add --json for structured output)
cargo run -- summary --demo -t 4
cargo run -- tree --demo -t 4
cargo run -- timeline --demo
cargo run -- inspect --demo -t 4 --preview
cargo run -- lint --demo -t 4
cargo run -- diff --demo --from 3 --to 4

# Discover local agent session logs on your machine
cargo run -- sessions

# Pipe any raw LLM API request JSON via stdin
cat request.json | cargo run -- summary
cat request.json | cargo run -- tree

# Live-watch a session file as an agent writes to it
cargo run -- watch ~/.claude/projects/<project>/<session>.jsonl

# Live transparent HTTP proxy + interactive TUI
cargo run -- proxy --port 8787 --tui
# Then in another terminal:
ANTHROPIC_BASE_URL=http://127.0.0.1:8787 claude
OPENAI_BASE_URL=http://127.0.0.1:8787/v1 codex
```

## TUI Keyboard Shortcuts

| Key | Action |
| --- | --- |
| `1`–`5` / `Tab` | Switch tabs (`Overview`, `Token Tree`, `Timeline`, `Inspector`, `Lint & Diff`) |
| `[` / `]` | Previous / Next turn |
| `j` / `k` / `↑` / `↓` | Move selection |
| `Enter` / `l` / `h` | Expand/collapse tree nodes or jump to block in Inspector |
| `/` / `f` / `o` | Search, cycle filter, toggle chronological vs largest-first sort (Inspector) |
| `e` / `x` | Edit or remove the selected Inspector block |
| `J` / `K` / `PgUp` / `PgDn` | Scroll content preview (Inspector) |
| `d` / `<` / `>` | Toggle Lint vs Diff focus; adjust Diff baseline turn |
| `s` | Open Local Session Switcher (Claude/Codex/Gemini/Antigravity/OpenCode/Demo) |
| `F` | Toggle auto-follow latest turn in Watch / Proxy mode |
| `?` / `q` | Toggle help / Quit |

## Editing context in the Inspector

Press `4`, select a block, then press `e` to edit or `x` to remove it. In the editor, use the arrow keys to move, `Enter` for a new line, `Ctrl+U` to clear the text, and `Ctrl+S` to save. Confirm removal with `Enter`. `Esc` cancels either action.

- **Demo or opened file.** Edit the text of a system prompt, conversation message or tool result, or remove any selected block. The token estimates and analysis update for the in-memory session. Changes affect only the selected turn and last until you reload or quit.
- **Live proxy** (`cviz proxy --tui`). Select a captured OpenAI Chat Completions, OpenAI Responses, or Anthropic Messages tool result. Save a replacement before the client sends the next request containing that result. The proxy matches the endpoint, client headers used for scoping, tool call ID and original text. Captures contain the request actually forwarded. Removing or clearing a result replaces its output text with `[output removed]` and preserves the tool response envelope. To undo an override, open the editor for that result, press `Ctrl+R`, then `Ctrl+S`. Overrides expire when the proxy exits.
- **Live eligibility.** Outputs must be strings or a single text part with a unique call ID in the payload. Multipart results, Gemini requests and history held only on the provider are outside this first implementation. Earlier captures and the agent's transcript retain their original contents.
- **Watch mode.** The Inspector follows the source file. To edit a snapshot, open that file with `cviz tui <file>`.
