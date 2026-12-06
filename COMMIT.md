Add cviz, a CLI and TUI for LLM context windows

- Add Rust project scaffold with Cargo manifest, lockfile and README
- Add unified context model and token counting via tiktoken
- Add parsers for Claude Code, Codex, Gemini, OpenCode and raw
  Anthropic/OpenAI/Gemini API payloads, with session discovery
- Add analysis: token breakdown, cost, cache boundaries and lint
  checks (duplicates, unused tools, oversized output, retry loops)
- Add turn-to-turn diff of context contents
- Add static CLI renderers for summary, tree, timeline, inspect,
  lint and diff, with JSON output
- Add interactive Ratatui TUI with five tabs, search, filters and
  theming
- Add block editing in the TUI and proxy-side edit application
- Add transparent streaming HTTP proxy that records JSONL captures
- Add file watcher for live session updates
- Add built-in demo session for trying every view
