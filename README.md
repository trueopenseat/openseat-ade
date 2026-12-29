# OpenSeat ADE

A place to work with a coding agent in the browser. On one side is the agent, in its own terminal. On the other is a panel where it shows you things: differences, diagrams, documents, plots. Later there will be R and Python consoles that you and the agent share.

**Status: early.** The terminal and the panel work. The consoles come next:

1. the agent's terminal and the panel: **done**
2. a shared R console
3. a shared Python console

Linux only for now. It works with command-line agents that you have installed; none is included. Tried in a conversation with Claude Code. Codex, Gemini and OpenCode are set up too, but no conversation with them has been tried yet.

## Use

```
cargo build --release
target/release/openseat-ade ~/my-project
```

Open the address it prints and choose your agent. Then talk to it as always, and ask it to show you things: "draw how a request is handled", "show me the difference", "make a table of the results". Select something in the panel to ask about it.

| Option | Meaning |
| --- | --- |
| `--agent NAME` | start this agent and do not ask |
| `--port N` | use this port; otherwise 8495, or a free one |
| `--config FILE` | use this file instead of `~/.config/openseat-ade/config.toml` |

Ctrl-C ends the program and the agent.

### Find things again

**Ctrl+Shift+P** (Cmd+Shift+P, or F1) opens a box that finds commands, and everything the agent has shown or given you in this folder, by name. *History* opens it without the commands. This also covers earlier sessions.

The agent sees only what it showed in the current session. For older things it has to ask, and the page asks you.

The history is on your disk, in `~/.local/state/openseat-ade/history`: at most 500 entries or 500 MB for each folder, then the oldest go. ✕ deletes an entry.

### The agent's side

The agent has a command `ade`:

| Command | What it does |
| --- | --- |
| `ade show FILE` | shows Markdown, HTML, PDF, pictures, CSV, Mermaid diagrams, differences or text |
| `ade show --diff [ARG]` | shows `git diff ARG` |
| `ade look` | tells what you see now and what you selected |
| `ade give FILE` | gives you a file to download |
| `ade list`, `ade open NAME`, `ade read NAME` | finds, shows again or reads what it showed before |

The agent must be allowed to run `ade` and to write to `/tmp`.

### Another agent

Any command-line agent can be added to the configuration file. Only `command` is needed:

```toml
[agent.mine]
command = ["my-agent"]
intro = ["--system-prompt", "{intro}"]  # how it takes the text about the panel
resume = ["--continue"]                 # how it continues the last conversation
```

## Security

- The program listens on this machine only. The address contains a key; whoever has it controls the agent.
- What the agent shows runs in a locked frame: it cannot reach the page or your files, and cannot load or send anything by HTTP or WebSocket. One gap is known: WebRTC, which browsers do not let a page forbid.
- The question about earlier sessions keeps an honest agent out. An agent that may read your home folder could read the files of the history itself.
- The agent itself is not locked in. It can do what you can do, within its own permissions.

## Test

```
cargo test
cargo build && node --test tests/browser/page.test.js
```

The second needs Node.js, Python 3 and [Playwright](https://playwright.dev) with Chromium. The needed Rust version is in `rust-toolchain.toml`.

## Licence

Apache-2.0, see [LICENSE](LICENSE).

The program contains xterm.js, marked, Mermaid, diff2html and PDF.js. Their licences are in [web/vendor/licences](web/vendor/licences).
