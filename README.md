# OpenSeat ADE

A place to work with a coding agent in the browser. On one side is the agent, in its own terminal. On the other is a panel where it shows you things: differences, diagrams, documents, plots. Below it are R, Python, Julia and Elixir consoles that you and the agent share.

**Status: early.** The terminal, the panel and the consoles work.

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
| `--socket PATH` | listen on a Unix socket instead of a port. For the OpenSeat Studio, which opens the page on a phone or another computer; there is no key, because the Studio checks who comes in |

Ctrl-C ends the program and the agent.

To offer it in the OpenSeat Studio, its operator writes a session type definition whose command is `openseat-ade --socket {socket} {workspace}`.

### Find things again

**Ctrl+Shift+P** (Cmd+Shift+P, or F1) opens a box that finds commands, and everything the agent has shown or given you in this folder, by name. *History* opens it without the commands. This also covers earlier sessions.

The agent sees only what it showed in the current session. For older things it has to ask, and the page asks you.

The history is on your disk, in `~/.local/state/openseat-ade/history`: at most 500 entries or 500 MB for each folder, then the oldest go. ✕ deletes an entry.

### Consoles

The agent runs code in a console that you see, and you can type in it too. You share the variables: load the data yourself and let the agent plot it, or the other way round. Open one with its button, or let the agent start it. The page asks you once in a session whether the agent may run code.

| | Needs | In the panel |
| --- | --- | --- |
| R | `R` | plots, `View(x)`, help, HTML widgets |
| Python | `python3`; `.venv` in the folder comes first; uses IPython if it is there | matplotlib figures, pandas and polars tables, objects with an HTML or PNG form, `view(x)` |
| Julia | `julia` | whatever can show itself as PNG, SVG or HTML |
| Elixir | `iex` | `view(x)`: lists of maps as tables, the rest as text |

You install the languages; only those that are found are offered. An interruption in Elixir loses its variables, because IEx starts anew.

Another command for a language goes into the configuration file (`r`, `py`, `jl` or `ex`):

```toml
[console.py]
command = ["/opt/python/bin/python3"]
```

A language is one entry in `src/lang.rs` and one start file in `consoles/`. The comment in `src/lang.rs` says what the start file has to do.

### The agent's side

The agent has a command `ade`:

| Command | What it does |
| --- | --- |
| `ade show FILE` | shows Markdown, HTML, PDF, pictures, CSV, Mermaid diagrams, differences or text |
| `ade show --diff [ARG]` | shows `git diff ARG` |
| `ade look` | tells what you see now and what you selected |
| `ade run LANG CODE` | runs code in the shared console; without `CODE`, tells what happened there |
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
- With `--socket` there is no key and no port. Only your own account can open the socket, but every program that runs as you can, also an agent without a sandbox. Put nothing in front of it that does not check who comes in.
- What the agent shows runs in a locked frame: it cannot reach the page or your files, and cannot load or send anything by HTTP or WebSocket. One gap is known: WebRTC, which browsers do not let a page forbid.
- The question about earlier sessions keeps an honest agent out. An agent that may read your home folder could read the files of the history itself.
- Code in a console runs as you, outside any sandbox that the agent has of its own. That is why the page asks first.
- The agent itself is not locked in. It can do what you can do, within its own permissions.

## Test

```
cargo test
cargo build && node --test tests/browser/*.test.js
```

The second skips languages that are not installed. It needs Node.js, Python 3, `openssl` and [Playwright](https://playwright.dev) with Chromium. The needed Rust version is in `rust-toolchain.toml`.

## Licence

Apache-2.0, see [LICENSE](LICENSE).

The program contains xterm.js, marked, Mermaid, diff2html and PDF.js. Their licences are in [web/vendor/licences](web/vendor/licences).
