# cviz

Dev tools for your LLM agent's context window: see what is in it, what it costs, and what to fix.

[![cviz demo: Context, Turns, History and Issues of a session](docs/demo.gif)](docs/demo.mp4)

- **Context**: what is in the window at any turn, largest first, with the content, age and cost of each block
- **Turns**: what each request added, dropped and cost, and why the prompt cache was lost
- **History**: every block the session ever held, including what a compaction dropped
- **Issues**: what cost the most, such as lost caches, repeated reads, large outputs and unused tools

It finds the sessions of Claude Code, Codex, Gemini CLI, Antigravity and OpenCode by itself. It also reads Anthropic, OpenAI and Gemini API requests from a file or stdin, and can capture live traffic as a proxy.

## Install

Linux and macOS:

```bash
curl -fsSL https://raw.githubusercontent.com/s-a-tanjim/cviz/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/s-a-tanjim/cviz/main/install.ps1 | iex
```

From source:

```bash
cargo install --git https://github.com/s-a-tanjim/cviz
```

Run the same command again to update. See [installer options](docs/guide.md#installer-options) for choosing a version or directory, and uninstalling.

## Use

```bash
cviz                        # all your sessions, this directory's first
cviz --demo                 # the demo session from the video
cviz path/to/session.jsonl  # one session file
cviz watch session.jsonl    # follow a file as the agent writes to it
cviz usage                  # tokens and estimated cost over time
cviz summary --demo         # plain output; also tree, timeline, inspect, lint, diff
cat request.json | cviz summary --json
```

In the TUI, `Enter` goes in, `Esc` goes back, `[` `]` step through the turns, `/` searches and `?` lists all keys.

To see the exact requests an agent sends, and edit tool results on the way, run the proxy and point the agent at it:

```bash
cviz proxy --tui
ANTHROPIC_BASE_URL=http://127.0.0.1:8787 claude     # in another terminal
OPENAI_BASE_URL=http://127.0.0.1:8787/v1 codex
GEMINI_API_BASE_URL=http://127.0.0.1:8787 gemini
```

Costs are estimates from public list prices, not what you were billed.

## More

- [Guide](docs/guide.md): the TUI in detail, all keys, editing context, usage statistics, the proxy
- [Development](docs/development.md): building, CI and releases

## License

MIT
