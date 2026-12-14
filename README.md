# orcabots

Orcabots is a standalone Rust terminal inbox for Orca bots on Linux and macOS. It runs an installed Orca CLI as a subprocess. No Rex, database, background service or bot credentials are required by this binary.

## Start

With a running Orca runtime, use `nix run .` or `cargo run --locked`. Build the single executable with `nix build` and run `./result/bin/orcabots`. The flake targets x86_64 Linux, aarch64 Linux and Apple Silicon macOS. Its nixpkgs revision no longer supports Intel macOS.

```sh
orcabots
orcabots --env local --run run_example
orcabots inbox
orcabots inbox --json
```

### Sending from a terminal

Orca 1.4.299 supports reading bot and chat lists, transcripts and item activity with an accessible runtime. Its `agent send` accepts text only as an argument. **Regular chat sends are disabled on that version.** Orcabots never substitutes an agent handoff for a user message. It checks `agent-context` first and blocks direct chat sends while checking, after a lookup failure, or when a required flag is missing. Restart after changing the CLI.

These examples require a CLI advertising `agent send --text-file`, plus support for the requested options. A wait observes one turn for up to 60 seconds. Inspect the result and transcript before assuming success.

```sh
printf '%s\n' 'What changed?' | orcabots ask Atlas
orcabots ask Atlas 'Check the build' --chat chat_id --now --wait
```

An explicit `--mail` or `--chat new` sends an agent handoff. This requires an Orca caller context and permission. It has different delivery and reply semantics and is unavailable in an ordinary shell. Item writes such as `orcabots reply 42` require a permitted bot context. Orca decides access. Orcabots never supplies a caller identity.

Use stdin for sensitive text. Omitting the positional text reads through EOF. Literal command arguments may be recorded by your shell. The subprocess receives message bodies through stdin and runs in `/`. Global flags override the command-specific environment variables `<prefix>_CLI_COMMAND` and `<prefix>_ENVIRONMENT` where prefix is `ORCA_CLI_COMMAND` or `orca`. The normal fallbacks are `ORCA_CLI_COMMAND`, then `orca` or `orca-ide`, and `ORCA_ENVIRONMENT`, then `local`. Override with `--orca-bin PATH` and `--env NAME`. Use an absolute path for custom tools.

## Controls

| Keys | Action |
| --- | --- |
| 1 / 2 / 3 | Inbox, Chats including closed chats, Items including closed items and pending gates |
| Tab, h / l, arrows, Enter | Switch panes or enter details. Under 100 columns use b to flip panes |
| j / k, PgUp / PgDn, g / G | Move, page, jump to start or end. G resumes following new messages |
| t, N, r, ?, q | Expand tool records, toggle bell, refresh, help, quit |
| i, m, n | Compose, send orchestration mail to an existing chat, start a new chat |
| Enter, arrows, Home / End, Ctrl+E | New line, move, edit in the executable named by EDITOR (defaults to vi) |
| Esc, Ctrl+S, Ctrl+X | Keep the draft, submit, steer a running chat with --now |
| R / H / D | Replay the original request where offered. After checking history, press H to confirm the check and D to unlock sending |
| Item detail j / k, Space, Enter | Highlight an option, toggle it, review the answer. A star marks a recommendation |
| Item detail i / d / c | Comment, enter a completion note, enter a cancellation reason. Confirm with Ctrl+S |
| Item detail g, ], o | Jump to the linked chat, cycle web links, open with xdg-open or open |

Synthetic example using fictional bots and tasks

```text
 ORCABOTS  1 Inbox 3   2 Chats 1   3 Items 2   lab
┌ Bots ────────────────────────┐┌ Atlas · needs-you · #42 Release ─────────────────────────────┐
│Atlas needs-you               ││# #42 Release                                                │
│  #42 Release                 ││needs-you                                                    │
│Gate pending                  ││Done means All checks pass                                   │
│  Approve preview?            ││Deploy?                                                      │
│Beacon working                ││  [ ] Go                                                     │
│  Test run                    ││› [x] Hold ★ recommended                                     │
└──────────────────────────────┘└─────────────────────────────────────────────────────────────┘
 Space pick · Enter review · i reply · g chat · o open · ] link · d done · c cancel · ? help
```

## Runtime contract and limits

- The inbox sorts needs-you first, then blocked, waiting and pending gates, then active work, unread chats and recent activity. JSON includes all rows, including closed history, plus warnings. Chat activity changes supply an in-memory unread approximation when the server omits it. Drafts and retries live only in this process. The timer shows elapsed time since selection.
- Inbox and Chats show the bot directory as soon as it arrives. Select a conversation for `i` or `m`, or use `n` on a bot row to start a new chat.
- The TUI loads chats and items for up to three bots at once, then groups visible rows by bot in each tab. The highest-priority visible row determines the position of each bot. Rows within a group keep their priority order, and ↳ marks additional rows for the same bot. Tab counts include multiple rows for a bot with several conversations. A partial refresh keeps previous rows for failed sources. List warnings appear separately from operation results. Press `r` to retry.
- Automatic refresh starts seven seconds after the previous list request finishes and pauses while editing. The selected chat refreshes every two seconds with the latest 100 entries. Item events use the last event ID. Slow commands can extend either interval. Tool expansion shows only the fields Orca returns. Markdown is line-based with styled headings, bold, lists, quotes, pipe tables and fenced code.
- Server and client bots are shown as read-only. Select their host directly with `--env`. Ask resolves an open Home chat by default. Use a unique bot name or ID and an exact chat ID. A new chat sends a handoff titled Orcabots. Mail and new chats do not support agent wait or steering.
- A timeout after launch, unreadable response or other uncertain delivery locks new submissions in the TUI. Review the destination history including any new chat. H records your confirmation and D explicitly unlocks sending. Neither action resends. The lock is in memory and ends on exit. Separate CLI invocations share no lock.
- R is available only on the original destination when the CLI provides a requestId and supports replay. It keeps the operation, target and body unchanged. For CLI replay use the same caller, host, operation, exact chat and body with `--retry-request ID`. Item changes have no retry. Never repeat an uncertain write without verifying history.
- Item choice review shows selected answers separately above your editable comment. Reopening with Enter replaces the choice while retaining the comment. Use i for a comment alone. If terminal reinitialization fails after editing, Orcabots restores the terminal and exits.
- Gate discovery may require `--run ID` and permission in that run. Resolution accepts only a listed option because Orca requires the selection in argv. Arbitrary gate text is disabled. Item quick replies are ordinary comments. Question layouts, gate choices, paired hosts and all write paths were tested with synthetic data or mocks only.
- Only HTTP(S) and GitHub PR links open externally. The editor must be a single executable. The CLI may omit closed agents, archived histories or entries beyond its read limit.

## Development

```sh
nix develop
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
nix flake check
```

The integration suite launches a temporary fake CLI. It does not require a live runtime. The process adapter lives in src/orca, models and operations in src/domain, and interfaces in src/cli and src/tui.
