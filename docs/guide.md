# Guide

## Using the TUI

The TUI goes from all sessions to one session to one block. `Enter` goes in, `Esc` goes back, and the top line says where you are.

- **Home** lists every session on the machine, this directory's first, with a usage summary above and the selected session beside it. `u` opens usage by day, project and model. If the directory has no sessions, its closest parent with sessions is used, also for `cviz usage --here`. Sessions without any request are hidden and counted; `t` shows them. Sessions above 100 MB are not read until you open them, and opening one has to be confirmed because of the memory it may take.
- **A session** has a strip on top that shows the context window at every turn (a turn is one API request). Marks below it show your messages (`·`), lost cache (`!`) and compactions (`↓`). Click or drag the strip, or press `[` `]`, to move through the session; everything below follows. The line under it says how full the window is, what this turn changed, how much came from the cache and what it cost. When the window is filling up, it also says in about how many turns it will be full. There are four tabs:
  1. **Context**: what is in the window now, by category, largest first. The selected block or group is explained on the right: its content, when it entered, and what sending it has cost so far.
  2. **Turns**: every request under the message that caused it, with its size, change, cache share and cost. The pane beside it has the bill, why the cache was lost, and the blocks that came and went.
  3. **History**: every block the session ever held, how long it stayed and what it cost in total. Search goes through the whole session, including what a compaction dropped. Thinking whose text was not recorded is one row. `g` adds blocks up by file and tool.
  4. **Issues**: what cost the most over the whole session, such as lost caches, repeated reads, large outputs and unused tools, each with a way to its block. `a` switches to the findings about the selected turn.

`cviz` without input starts on Home. With a file, `--demo`, piped input, `cviz watch` or `cviz proxy --tui` it starts in that session. `--limit` applies to every session opened from the TUI, `--turn` only to the one loaded at launch.

Sessions opened from Home are followed: when the agent writes to the file, new turns appear without moving you away from where you are, unless you were on the newest turn. Files above 16 MB, and sessions you edited, show "changed on disk" instead until you press `R`. `cviz watch` follows files of any size. If the file is removed or emptied, the last loaded copy stays on screen and the footer says so until the file is back.

The context of a Claude Code or Codex session is rebuilt from its transcript, with one turn per request, and its total follows the size the API reported. What the transcript does not itemise (system prompt, tool schemas, attachments, reminders) appears as inferred blocks. `cviz proxy --tui` shows the real request instead. If the rebuilt blocks add up to much more than the API reported, they are scaled down, and a note says that the total is right but its split is estimated.

If a transcript exists in several project folders, for example after a directory was renamed, it counts once: the most complete copy is read, and it is listed under the project whose directory still exists.

Costs are estimates from public prices. The cost of a block is its share of every request that contained it.

Buttons, lists, the strip and the usage chart can also be clicked; the wheel scrolls the pane under the pointer.

### Keys

| Where | Key | Action |
| --- | --- | --- |
| Anywhere | `Enter` / `Esc` | Go in / go back |
| | `?` / `q` | Help / quit |
| Lists | `j` `k` / `↓` `↑` | Move the selection |
| | `PgDn` `PgUp`, `Ctrl-d` `Ctrl-u` | Page or half a page down / up (in Context they scroll the content) |
| | `Home` `End` | First / last entry |
| | `h` `l` / `←` `→` | Fold / unfold a group |
| Home | `/` | Search the sessions |
| | `u` | Usage by day, project and model |
| Session | `1`–`4`, `Tab` | Context, Turns, History, Issues |
| | `[` / `]` | Previous / next turn |
| | `{` / `}` | Previous / next message of yours |
| | `F` | Follow new turns, or stop |
| | `R` | Reload the file from disk, dropping in-memory edits |
| Context | `/`, `f` | Search the blocks / show only some |
| | `g` / `o` | Grouped or one flat list / by size or in order |
| | `Space` / `J` `K` | Scroll the content |
| | `y` | Copy the block to the clipboard (the terminal needs OSC 52) |
| | `e` / `x` | Edit / remove the block |
| Turns | `Enter` | Into the changes; once more to read the block |
| | `n` / `N` | Next / previous compaction or lost cache |
| | `<` / `>` | Compare with an earlier / later turn |
| History | `/` | Search the whole session |
| | `g` / `o` | Single blocks or by file and tool / sort by cost, size or age |
| Issues | `a` | The whole session or the selected turn |

`?` lists the rest.

## Editing context

In the Context tab, select a block, then press `e` to edit or `x` to remove it. In the editor, use the arrow keys to move, `Enter` for a new line, `Ctrl+U` to clear the text, and `Ctrl+S` to save. Confirm removal with `Enter`. `Esc` cancels either action.

- **Demo or opened file.** Edit the text of a system prompt, conversation message or tool result, or remove any selected block. The token estimates and analysis update for the in-memory session. Changes affect only the selected turn and last until you reload, open another session or quit.
- **Live proxy** (`cviz proxy --tui`). Select a captured OpenAI Chat Completions, OpenAI Responses, or Anthropic Messages tool result. Save a replacement before the client sends the next request containing that result. The proxy matches the endpoint, client headers used for scoping, tool call ID and original text. Captures contain the request actually forwarded. Removing or clearing a result replaces its output text with `[output removed]` and preserves the tool response envelope. To undo an override, open the editor for that result, press `Ctrl+R`, then `Ctrl+S`. Overrides expire when the proxy exits.
- **Live eligibility.** Outputs must be strings or a single text part with a unique call ID in the payload. Multipart results, Gemini requests and history held only on the provider are outside this first implementation. Earlier captures and the agent's transcript retain their original contents.
- **Watch mode.** The session follows the source file. To edit a snapshot, open that file with `cviz tui <file>`.

## Usage statistics

`cviz usage` adds up tokens, estimated cost, sessions and requests over every local agent session, with a daily chart and breakdowns by project, model and agent:

```bash
cviz usage                  # last 30 days, all projects
cviz usage --days 7 --here  # last week, only the current directory's project
cviz usage --all-time       # everything on disk (same as --days 0)
cviz usage --json           # structured output, including the daily series
```

Subagents and git worktrees under `.claude/worktrees/` count towards their main project. Days follow your local time zone. Costs are estimates from built-in list prices, not what you were billed.

Scan results are cached in `cviz/usage-index-v1.json` under your user cache directory (`~/.cache` on Linux, `~/Library/Caches` on macOS, `%LOCALAPPDATA%` on Windows), or under `$CVIZ_CACHE_DIR` if set, so only new and changed sessions are read again. The cache holds session titles and the start of each session's first prompt. It is safe to delete.

## Live proxy

Run cviz as a transparent local proxy and point your agent at it to see the exact requests it sends:

```bash
cviz proxy --tui            # listens on http://127.0.0.1:8787

# Then in another terminal:
ANTHROPIC_BASE_URL=http://127.0.0.1:8787 claude
OPENAI_BASE_URL=http://127.0.0.1:8787/v1 codex
GEMINI_API_BASE_URL=http://127.0.0.1:8787 gemini
```

Useful flags: `-p/--port`, `--host`, `-u/--upstream` (`auto`, `anthropic`, `openai`, `gemini`, or a custom base URL such as `https://openrouter.ai/api`) and `-o/--output` (capture file; defaults to `~/.local/share/cviz/captures/`). Captures show up in `cviz sessions` and on Home.

## Installer options

Run the same command again to update. Each script both installs and updates:

- **Not installed:** downloads the latest release to `~/.local/bin` (Windows: `%LOCALAPPDATA%\Programs\cviz`). On Linux and macOS it tells you if that directory isn't on your `PATH`; on Windows it adds it to your user `PATH`.
- **Already installed:** updates the existing `cviz` on your `PATH` in place, wherever it lives. If it's already the latest version, nothing is downloaded. On Windows a running `cviz.exe` is replaced too.

Downloads are checked against their SHA-256 checksum. On Linux and macOS `sudo` is used only when the install directory isn't writable; on Windows no administrator rights are needed for the default directory. Prebuilt binaries are available for Linux (x86_64 and aarch64, static musl builds), macOS (Intel and Apple Silicon) and Windows (x64, which also runs on Windows 11 on ARM).

| `install.sh` (after `sh -s --`) | `install.ps1` | Effect |
| --- | --- | --- |
| `--version <tag>` | `-Version <tag>` | Install a specific release, e.g. `v0.1.0` (default: latest; also `CVIZ_VERSION`) |
| `--dir <path>` | `-Dir <path>` | Install to this directory instead (also `CVIZ_INSTALL_DIR`) |
| `--force` | `-Force` | Reinstall even if that version is already installed |
| `--uninstall` | `-Uninstall` | Remove `cviz` (on Windows, also its `PATH` entry once the directory is empty) |

```bash
curl -fsSL https://raw.githubusercontent.com/s-a-tanjim/cviz/main/install.sh | sh -s -- --version v0.1.0
```

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/s-a-tanjim/cviz/main/install.ps1))) -Version v0.1.0
```
