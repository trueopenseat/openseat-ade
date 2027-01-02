# OpenSeat ADE

A place to work with a coding agent in the browser. On one side is the agent, in its own terminal. On the other is a panel where it shows you things: differences, diagrams, documents, plots. It can also show a web browser, and below it are R, Python, Julia and Elixir consoles. You and the agent share these.

**Status: early.** The terminal, the panel, the consoles and the browser work.

Linux only for now. It works with command-line agents that you have installed; none is included. Tried in a conversation with Claude Code. Codex, Gemini and OpenCode are set up too, but no conversation with them has been tried yet.

## Install

One file for Linux on x86-64, any distribution, without root:

```sh
cd "$(mktemp -d)"
u=https://github.com/trueopenseat/openseat-ade/releases/latest/download
f=openseat-ade-x86_64-linux.tar.gz
curl -fLO "$u/$f" -O "$u/$f.sha256" &&
sha256sum -c "$f.sha256" && tar -xzf "$f" &&
install -Dm755 openseat-ade/openseat-ade ~/.local/bin/openseat-ade
```

The same lines update it, also while a session runs. The checksum finds a damaged download, not a forged release. If the shell does not find `openseat-ade`, sign in again or add `~/.local/bin` to your `PATH`. To remove it, delete that file, and if you want also `~/.config/openseat-ade` and `~/.local/state/openseat-ade`.

If `curl` answers 404, there is no release yet. Build it with [Rust](https://rustup.rs) instead:

```
git clone https://github.com/trueopenseat/openseat-ade && cd openseat-ade &&
cargo build --release && install -Dm755 target/release/openseat-ade ~/.local/bin/openseat-ade
```

### For everybody on a machine, and in the OpenSeat Studio

The operator takes the same lines with this as the last one:

```
sudo install -Dm755 openseat-ade/openseat-ade /usr/local/bin/openseat-ade
```

For the Studio, also:

1. `sudo install -Dm644 openseat-ade/studio/openseat-ade.toml /etc/openseat-studio/session-types.d/openseat-ade.toml`
2. Add `"openseat-ade"` to `enabled` under `[session_types]` in `studio.toml`, and start the Studio again.

Program and definition belong to root, so that nobody else can change what the Studio starts. After an update of the program, replace the definition too: it names the versions it fits.

## Use

```
openseat-ade ~/my-project
```

Open the address it prints and choose your agent. Then talk to it as always, and ask it to show you things: "draw how a request is handled", "show me the difference", "make a table of the results". Select something in the panel to ask about it.

| Option | Meaning |
| --- | --- |
| `--agent NAME` | start this agent and do not ask |
| `--port N` | use this port; otherwise 8495, or a free one |
| `--config FILE` | use this file instead of `~/.config/openseat-ade/config.toml` |
| `--socket PATH` | listen on a Unix socket instead of a port. For the OpenSeat Studio, which opens the page on a phone or another computer; there is no key, because the Studio checks who comes in |

Ctrl-C ends the program and the agent.

What you select in a terminal is copied at once. With an agent that takes the mouse, such as Claude Code, the agent does the selecting; hold Shift to select by yourself (not on a Mac). On a touch screen, one finger scrolls.

### Find things again

**Ctrl+Shift+P** (Cmd+Shift+P, or F1) opens a box that finds commands, and everything the agent has shown or given you in this folder, by name. *History* opens it without the commands. This also covers earlier sessions.

The agent sees only what it showed in the current session. For older things it has to ask, and the page asks you.

The history is on your disk, in `~/.local/state/openseat-ade/history`: at most 500 entries or 500 MB for each folder, then the oldest go. Pages with data have 200 MB of that. ✕ deletes an entry when you press it twice.

### Consoles

The agent runs code in a console that you see, and you can type in it too. You share the variables: load the data yourself and let the agent plot it, or the other way round. Open one with its button, or let the agent start it. The page asks you once in a session whether the agent may run code.

| | Needs | In the panel |
| --- | --- | --- |
| R | `R` | plots, `View(x)`, help, HTML widgets |
| Python | `python3`; `.venv` in the folder comes first; uses IPython if it is there | matplotlib figures, pandas and polars tables, objects with an HTML or PNG form, `view(x)`, also for a list of dictionaries |
| Julia | `julia` | whatever can show itself as PNG, SVG or HTML |
| Elixir | `iex` | `view(x)`: lists of maps as tables, the rest as text |

You install the languages; only those that are found are offered. An interruption in Elixir loses its variables, because IEx starts anew.

Another command for a language goes into the configuration file (`r`, `py`, `jl` or `ex`):

```toml
[console.py]
command = ["/opt/python/bin/python3"]
```

A language is one entry in `src/modules/consoles/lang.rs` and one start file in `consoles/`. The comment in `lang.rs` says what the start file has to do.

### Browser

The agent can open a web page in the panel, for example the one you are building. You see it, and can click and type in it too. The page asks you once in a session whether the agent may use a browser.

It needs Chromium or Google Chrome, which you install. It runs without a window, with a new profile that is deleted at the end: none of your sign-ins are in it, and none are kept. It opens only `http` and `https`, and refuses downloads. The agent can read what you type there.

When a page asks for a file, the panel asks you. The page gets only what you choose, at most 10 MB at once; a whole folder cannot be chosen. Ctrl+C or Cmd+C copies what is selected in the page, and so does *Copy what is selected in the browser* in the box of commands. A button of the page that copies by itself does not reach your clipboard. A click on a field for a date, a time or a colour opens the same kind of field in the panel. Inside a frame that shows another site, choosing a file and copying do not work.

Another command for it goes into the configuration file:

```toml
[browser]
command = ["/opt/chromium/chrome"]
```

### The agent's side

The agent has a command `ade`:

| Command | What it does |
| --- | --- |
| `ade show FILE` | shows Markdown, HTML, PDF, pictures, CSV, Mermaid diagrams, differences or text |
| `ade show PAGE.html DATA...` | shows a page that draws large data, see below |
| `ade show --diff [ARG]` | shows `git diff ARG` |
| `ade look` | tells what you see now and what you selected |
| `ade run LANG CODE` | runs code in the shared console; without `CODE`, tells what happened there |
| `ade give FILE` | gives you a file to download |
| `ade browse URL` | opens a web page and prints its text and controls |
| `ade browse click WHAT`, `type WHAT TEXT`, `key NAME` | uses the page |
| `ade browse read`, `back`, `yes [TEXT]`, `no`, `close` | reads it again, goes back, answers a question of the page, ends the browser |
| `ade list`, `ade open NAME`, `ade read NAME` | finds, shows again or reads what it showed before |

The agent must be allowed to run `ade` and to write to `/tmp`.

### Large data

A page in the panel can load nothing, but it can get data that was shown along with it:

```
ade show points.html points.f32
```

In the page, `await ade.data("points.f32")` gives the bytes of the file as an `ArrayBuffer`, for example for `new Float32Array(...)` and WebGPU. The page and its data can have 32 MB together.

From the Python console, `view(page, "name", data={"points": x})` hands over the bytes of `x` without a file. `page` is the text of the page, and `x` a NumPy array or anything else with a buffer. Types are not converted. Here the limit is 64 MB.

### Another agent

Any command-line agent can be added to the configuration file. Only `command` is needed:

```toml
[agent.mine]
command = ["my-agent"]
intro = ["--system-prompt", "{intro}"]  # how it takes the text about the panel
resume = ["--continue"]                 # how it continues the last conversation
```

### A chat instead of the terminal

An agent that speaks version 1 of the [Agent Client Protocol](https://agentclientprotocol.com) can have a simpler chat in place of its terminal, which is easier on a phone. Name the command that starts it in this mode, and add `chat`:

```toml
[agent.gemini-chat]
command = ["gemini", "--acp"]
chat = "acp"
```

The panel, the consoles and `ade` work as before. `intro` and `resume` are not needed. Sign in to the agent in a terminal first. *Stop* ends the work on a message; "Stop the agent" in the box of commands ends the agent.

This was tried only with a stand-in, not yet with a real agent.

## Security

- The program listens on this machine only. The address contains a key; whoever has it controls the agent.
- With `--socket` there is no key and no port. Only your own account can open the socket, but every program that runs as you can, also an agent without a sandbox. Put nothing in front of it that does not check who comes in.
- What the agent shows runs in a locked frame: it cannot reach the page or your files, and cannot load or send anything by HTTP or WebSocket. A page gets only the data that was shown with it. Only a `.html` file can run scripts there; Markdown cannot. One gap is known: WebRTC, which browsers do not let a page forbid.
- The question about earlier sessions keeps an honest agent out. An agent that may read your home folder could read the files of the history itself.
- Code in a console runs as you, outside any sandbox that the agent has of its own. That is why the page asks first.
- In a chat, the agent asks before it does something only if its own settings say so. The question shows everything that the agent sends about it and marks the agent's own words, because they can be wrong. Some agents run commands from the settings in a folder without asking, so the page asks once whether you trust the folder.
- The browser is outside the sandbox of the agent too, and reaches the internet and the servers on this computer. It is controlled through a pipe and opens no port. What a page says is marked as content for the agent, but a page can still try to talk it into something.
- The agent itself is not locked in. It can do what you can do, within its own permissions.

## Test

```
./check
```

It runs every check and names the tests it skipped, for example of languages that are not installed. It needs Node.js, Python 3, `openssl` and [Playwright](https://playwright.dev) with Chromium. `ADE_BROWSER=firefox ./check` takes Playwright's Firefox instead. Some tests also need `bwrap`, `strace`, or `curl`, `setpriv` and `unshare` with a second account in `/etc/subuid`. The needed Rust version is in `rust-toolchain.toml`.

## Make a release

`./package` builds the archive and its checksum in `target/package`, and runs the tests in the browser with exactly that program. It needs the target once: `rustup target add x86_64-unknown-linux-musl`.

The version stands in `Cargo.toml` and in `studio/openseat-ade.toml`. A tag `v` and that version starts the only workflow, which checks, packages and makes a **draft** of a release. A person publishes it. Started by hand, the workflow only keeps the archive for some days. Nothing else starts it.

## Add a function

The program is a small core and a list of modules. The core has the connection to the page, the agent, the questions to you, and the items that were shown. Everything the agent can do with `ade` is a module.

1. Write `src/modules/NAME.rs` with a `MODULE`. It names only what it has; the rest comes from `Module::NONE`. `src/modules/give.rs` is the smallest one with a command and a part in the page, `src/module.rs` explains each field.
2. Add `mod NAME;` and `&NAME::MODULE` in `src/modules.rs`.
3. If it has something in the page, write `web/NAME.js` and `web/NAME.css`. The page loads them by itself. The script imports what it needs from the core: `page.js`, `panel.js`, `terminal.js`, `agent.js` and `finder.js`. Colours come only from the variables in `web/theme.css`, which follow light and dark. It also styles plain buttons, fields and dialogs; `class="main"` is for the one button that matters most.
4. Write `tests/browser/NAME.test.js`.

Four rules keep modules apart:

- A module uses the core and never another module. What two of them need belongs to the core.
- Its state stands in one lock, taken before the lock of the core. In a debug build, a wrong order is an error with a line number.
- It changes its state and tells the page under the same lock. When a page connects, it sends everything again.
- Much data, or many messages, go through `Page::hand`: send the next one when the page has taken the last. Otherwise a slow page loses its connection.

`src/modules/example.rs` is a complete module that exists only for the tests.

## Licence

Apache-2.0, see [LICENSE](LICENSE).

The program contains xterm.js, marked, Mermaid, diff2html and PDF.js. Their licences are in [web/vendor/licences](web/vendor/licences).
