//! Consoles that the person and the agent share, and `ade run`.

mod console;
mod lang;

use crate::client::wrong;
use crate::core::{Core, Page, Setup, private};
use crate::lock::{Level, Lock};
use crate::module::{Asked, Later, Module, Running};
use crate::term::{Event, Term, end};
use crate::text::{fenced, one_line, short};
use crate::wire::{Answer, Kind, Part};
use console::{Console, Message, Mode, listen};
use lang::{LANGS, Lang};
use rustix::process::Pid;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::os::unix::fs::DirBuilderExt;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::time::Instant;

pub static MODULE: Module = Module {
    name: "consoles",
    commands: &["run"],
    help: "  ade run LANG CODE      run code in the console that the user sees and types in too.
                         \"-\" instead of CODE reads it from standard input. LANG: r, py, jl, ex
  ade run LANG           what happened there since you last looked, also what the user typed
  ade run LANG --all     the whole output of your last code, if it was cut
  ade run LANG --stop    interrupt it
",
    notes: "Consoles start in the project folder. Variables stay. Plots, pages and widgets appear in the panel by
themselves, tables with View(x) in R and view(x) in Python and Elixir.
Python hands over arrays without a file: view(page, \"name\", data={\"x\": array}), where page is HTML text.
",
    ask,
    hears: &["console", "input", "resize", "screen"],
    questions: &[(
        "run",
        "Let the agent run code in consoles? It runs as you, also outside the limits that the \
         agent has of its own.",
    )],
    session: |setup| Map::from_iter([("consoles".into(), names(setup).into())]),
    script: include_str!("../../web/consoles.js"),
    style: include_str!("../../web/consoles.css"),
    start: |core| {
        let state = State {
            page: core.page.clone(),
            consoles: BTreeMap::new(),
            starts: 0,
            runs: 0,
        };
        Arc::new(Consoles {
            core,
            state: Lock::new(Level::Module, state),
        })
    },
    ..Module::NONE
};

/// The time for code, also if the question took a part of it.
const WAIT: Duration = Duration::from_secs(30);
const STARTS: Duration = Duration::from_secs(20);
/// After the end of a program, the console takes lines that were typed ahead.
/// If it shows none for so long, there is none.
const SETTLES: Duration = Duration::from_millis(500);
/// Output beyond this many letters is cut in the middle.
const MOST: usize = 20_000;

/// The tables `console` of the configuration.
#[derive(Debug, Default, Deserialize)]
pub struct Settings(BTreeMap<String, Own>);

/// Another command for a console.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Own {
    command: Vec<String>,
}

impl Settings {
    /// Names the first mistake.
    pub fn check(&self) -> Result<(), String> {
        for (name, own) in &self.0 {
            if lang::find(name).is_none() {
                return Err(format!("console.{name}: there are only {}", known()));
            }
            if own.command.first().is_none_or(|c| c.is_empty()) {
                return Err(format!("console.{name}: command is empty"));
            }
        }
        Ok(())
    }
}

fn known() -> String {
    LANGS.iter().map(|l| l.name).collect::<Vec<_>>().join(", ")
}

fn ask(args: &[&str]) -> Asked {
    let ["run", lang, args @ ..] = args else {
        return Err(wrong("use \"ade run LANG CODE\"."));
    };
    if lang::find(lang).is_none() {
        let text = format!("there is no console {lang:?}, only {}.", known());
        return Err(wrong(&text));
    }
    let (how, code) = match args {
        [] => ("news", String::new()),
        ["--all"] => ("all", String::new()),
        ["--stop"] => ("stop", String::new()),
        ["-"] => {
            let code = std::io::read_to_string(std::io::stdin());
            (
                "code",
                code.map_err(|e| (1, format!("cannot read the code: {e}.")))?,
            )
        }
        words => ("code", words.join(" ")),
    };
    let head = json!({"cmd": "run", "lang": lang, "how": how});
    Ok((head, code.into_bytes()))
}

/// The command of a language, if it can be used here.
fn command(setup: &Setup, lang: &Lang) -> Option<Vec<String>> {
    if let Some(own) = setup.config.console.0.get(lang.name) {
        return Some(own.command.clone());
    }
    let near = setup.folder.join(lang.local);
    if !lang.local.is_empty() && crate::config::installed(&near.to_string_lossy()) {
        return Some(vec![near.to_string_lossy().into_owned()]);
    }
    let command = lang.command.iter().find(|c| crate::config::installed(c))?;
    Some(vec![command.to_string()])
}

fn names(setup: &Setup) -> Vec<Value> {
    LANGS
        .iter()
        .filter(|l| command(setup, l).is_some())
        .map(|l| json!({"name": l.name, "title": l.title}))
        .collect()
}

/// What the person does to a console.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Do {
    Start,
    Interrupt,
    End,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum FromPage {
    Console {
        name: String,
        #[serde(rename = "do")]
        what: Do,
    },
    /// Without `term` these two are for the agent, and are not read here.
    Input {
        term: String,
        d: String,
    },
    Resize {
        term: String,
        rows: u16,
        cols: u16,
    },
    Screen {},
}

struct Consoles {
    core: Arc<Core>,
    state: Lock<State>,
}

struct State {
    page: Arc<Page>,
    consoles: BTreeMap<&'static str, Console>,
    starts: u32,
    /// How often the agent has run code.
    runs: u32,
}

impl Running for Consoles {
    fn attach(&self) {
        self.state.lock().tell_all();
    }

    fn hear(self: Arc<Self>, message: Value) {
        let Ok(message) = FromPage::deserialize(message) else {
            return;
        };
        let mut s = self.state.lock();
        match message {
            FromPage::Screen {} => s.tell_plot_size(),
            FromPage::Input { term: name, d } => {
                if let Some(console) = s.consoles.get_mut(name.as_str()) {
                    let before = console.mode;
                    console.typed(&d);
                    if console.mode != before {
                        s.tell_console(&name);
                    }
                }
            }
            FromPage::Resize {
                term: name,
                rows,
                cols,
            } => {
                if let Some(console) = s.consoles.get_mut(name.as_str()) {
                    console.size = (rows.clamp(2, 1000), cols.clamp(20, 1000));
                    if let Some(term) = &console.term {
                        term.resize(console.size.0, console.size.1);
                    }
                }
            }
            FromPage::Console { name, what } => {
                let Some(lang) = lang::find(&name) else {
                    return;
                };
                match what {
                    Do::Start => self.start_console(&mut s, lang),
                    Do::Interrupt => {
                        if let Some(console) = s.consoles.get_mut(lang.name) {
                            console.interrupt(lang.interrupt);
                        }
                    }
                    Do::End => {
                        if let Some(term) = s.consoles.get(lang.name).and_then(|c| c.term.as_ref())
                        {
                            tokio::spawn(end(term.group(), Duration::from_secs(5)));
                        }
                    }
                }
            }
        }
    }

    fn answer(self: Arc<Self>, request: Value, body: Vec<u8>, until: Instant) -> Later<Answer> {
        Box::pin(async move {
            let text = |key: &str| request[key].as_str().unwrap_or_default();
            let how = text("how");
            let code = (how == "code").then(|| String::from_utf8_lossy(&body).into_owned());
            self.run(text("lang"), code, how, until).await
        })
    }

    fn busy(&self) -> Vec<&'static str> {
        let s = self.state.lock();
        let busy = LANGS.iter().filter(|l| {
            let console = s.consoles.get(l.name);
            console.is_some_and(|c| c.mode == Mode::Busy)
        });
        busy.map(|l| l.title).collect()
    }

    fn groups(&self) -> Vec<Pid> {
        let s = self.state.lock();
        let terms = s.consoles.values().filter_map(|c| c.term.as_ref());
        terms.map(Term::group).collect()
    }
}

impl Consoles {
    fn start_console(self: &Arc<Self>, s: &mut State, lang: &'static Lang) {
        let old = s.consoles.get(lang.name);
        if old.is_some_and(|c| c.mode != Mode::Ended) {
            return;
        }
        let size = old.map_or((12, 80), |c| c.size);
        s.starts += 1;
        let start = s.starts;
        let dir = self
            .core
            .setup
            .command
            .with_file_name(format!("{}-{start}", lang.name));
        let mut console = Console::new(dir, size, &crate::random_hex(8), lang.soft);
        match self.launch(s, lang, &console, start) {
            Ok(term) => console.term = Some(term),
            Err(why) => {
                console.mode = Mode::Ended;
                console.output(format!("{why}\r\n").as_bytes());
                s.page.tell(
                    json!({"t": "output", "term": lang.name}),
                    format!("{why}\r\n").as_bytes(),
                );
            }
        }
        console.start = start;
        s.consoles.insert(lang.name, console);
        s.tell_console(lang.name);
    }

    fn launch(
        self: &Arc<Self>,
        s: &State,
        lang: &'static Lang,
        console: &Console,
        start: u32,
    ) -> Result<Term, String> {
        let (dir, size) = (console.dir.as_path(), console.size);
        let mut command =
            command(&self.core.setup, lang).ok_or(format!("{} is not installed.", lang.title))?;
        command.extend(lang.arguments(dir));

        let text = |e: std::io::Error| format!("The console cannot be prepared: {e}");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(text)?;
        listener.set_nonblocking(true).map_err(text)?;
        let port = listener.local_addr().map_err(text)?.port();
        let listener = tokio::net::TcpListener::from_std(listener).map_err(text)?;
        let key = crate::random_hex(16);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(dir)
            .map_err(text)?;
        private(
            &dir.join("door"),
            format!("{port}\n{key}\n{}\n", console.word()).as_bytes(),
        )
        .map_err(text)?;
        private(&dir.join(lang.start.0), lang.start.1.as_bytes()).map_err(text)?;
        let _ = private(&dir.join("size"), s.plot_size().as_bytes());

        let app = self.clone();
        let term = Term::start(
            &command,
            &self.core.setup.folder,
            &lang.variables(dir),
            size,
            move |event| app.console_event(lang.name, start, event),
        )?;
        let app = self.clone();
        let arriving = console.arriving.clone();
        tokio::spawn(async move {
            let tell = |message, body| app.console_message(lang.name, start, message, body);
            listen(listener, key, arriving, tell).await;
            app.console_lost(lang.name, start).await;
        });
        Ok(term)
    }

    /// Its messages will not come any more. It goes on as a plain terminal.
    async fn console_lost(&self, name: &'static str, start: u32) {
        let lost = |c: &mut Console| c.lost = true;
        if (self.state.lock().one(name, start)).map(lost).is_none() {
            return;
        }
        // At its end the connection goes first, and that is no news.
        tokio::time::sleep(SETTLES).await;
        let mut s = self.state.lock();
        if s.one(name, start).is_some_and(|c| c.mode != Mode::Ended) {
            s.tell_console(name);
        }
    }

    fn console_event(self: &Arc<Self>, name: &'static str, start: u32, event: Event) {
        let mut s = self.state.lock();
        let Some(console) = s.one(name, start) else {
            return;
        };
        let before = console.mode;
        let open = console.open;
        match event {
            Event::Output(data) => {
                let shown = console.output(&data);
                if let Some(term) = &mut console.term {
                    term.keep(&shown);
                }
                if !shown.is_empty() {
                    s.page.tell(json!({"t": "output", "term": name}), &shown);
                }
            }
            Event::Ended(_) => console.ended(),
        }
        let Some(console) = s.consoles.get(name) else {
            return;
        };
        if let Some(output) = console.open.filter(|_| console.open != open) {
            let app = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(SETTLES).await;
                let mut s = app.state.lock();
                if s.one(name, start).is_some_and(|c| c.settle(output)) {
                    s.tell_console(name);
                }
            });
        }
        if console.mode != before {
            s.tell_console(name);
        }
    }

    fn console_message(&self, name: &'static str, start: u32, message: Message, body: Vec<u8>) {
        let mut s = self.state.lock();
        let Some(console) = s.one(name, start) else {
            return;
        };
        let (kind, mime) = match message.kind.as_str() {
            "plot" if message.mime == "image/svg+xml" => (Kind::Image, "image/svg+xml"),
            "plot" => (Kind::Image, "image/png"),
            "table" => (Kind::Csv, ""),
            "html" => (Kind::Html, ""),
            "text" => (Kind::Text, ""),
            "done" => {
                let run = console.run.as_mut();
                if let Some(run) = run.filter(|r| r.number.to_string() == message.name) {
                    run.how = Some(message.how);
                }
                return;
            }
            _ => return,
        };
        let title = one_line(&message.name);
        let Some(parts) = parts(&title, kind, mime, message.data, body.len()) else {
            return;
        };
        // More on the same page of plots takes the place of what was there.
        let before = console
            .plot
            .filter(|p| kind == Kind::Image && p.0 == message.page);
        let mut core = self.core.state();
        let id = core.items.add(&title, false, parts, body);
        if let Some((_, old)) = before {
            core.items.remove(old);
        }
        if let Some(console) = s.consoles.get_mut(name) {
            if kind == Kind::Image {
                console.plot = Some((message.page, id));
            }
            console.shown.retain(|i| before.is_none_or(|b| b.1 != *i));
            console.shown.push(id);
        }
        core.items.show(id);
    }

    /// `ade run LANG`, with code, or to see what happened.
    async fn run(
        self: &Arc<Self>,
        name: &str,
        code: Option<String>,
        how: &str,
        until: Instant,
    ) -> Answer {
        let begun = Instant::now();
        let Some(lang) = lang::find(name) else {
            return Answer::new(2, format!("there is no console {name}."));
        };
        if command(&self.core.setup, lang).is_none() {
            let text = format!("{} is not installed, or not on the path.", lang.title);
            return Answer::new(1, text);
        }
        if let Err(no) = self.core.may("run", until).await {
            return no;
        }
        match (code, how) {
            (Some(code), _) => self.run_code(lang, &code, begun + WAIT, until).await,
            (None, "stop") => self.stop_code(lang, until).await,
            (None, how) => {
                let mut s = self.state.lock();
                if !s.consoles.contains_key(lang.name) {
                    return Answer::new(0, "The console was not started yet.");
                }
                if how == "all" {
                    let text = s.console(lang).result();
                    return Answer::new(0, fenced(&text));
                }
                self.report(&mut s, lang, false)
            }
        }
    }

    /// Waits for the code until `end`, and a little longer if the question took
    /// long, but not beyond `until`.
    async fn run_code(
        self: &Arc<Self>,
        lang: &'static Lang,
        code: &str,
        end: Instant,
        until: Instant,
    ) -> Answer {
        self.start_console(&mut self.state.lock(), lang);
        let time = STARTS.min(until.saturating_duration_since(Instant::now()));
        let starts = Instant::now() + time;
        while self.state.lock().console(lang).mode == Mode::Starting && Instant::now() < starts {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let news = {
            let mut s = self.state.lock();
            s.runs += 1;
            let number = s.runs;
            let console = s.console(lang);
            match console.mode {
                _ if console.typing => {
                    return Answer::new(1, "the user is typing there. Try again in a moment.");
                }
                Mode::Busy => {
                    let more = format!(
                        "the console is busy. \"ade run {0}\" shows its output, \"ade run {0} --stop\" interrupts it.",
                        lang.name
                    );
                    return Answer::new(1, more);
                }
                Mode::Starting => {
                    return Answer::new(
                        1,
                        format!(
                            "the console has not started within {} seconds. The user sees why.",
                            time.as_secs()
                        ),
                    );
                }
                Mode::Ended => {
                    let text = console.news();
                    return Answer::new(
                        1,
                        format!("the console did not start:\n{}", told(&text, MOST)),
                    );
                }
                Mode::Ready => {}
            }
            let file = console.dir.join(format!("{number}.{}", lang.extension));
            if let Err(e) = private(&file, code.as_bytes()) {
                return Answer::new(1, format!("the code cannot be handed over: {e}."));
            }
            let news = console.news();
            console.start_run(number, &lang.call.replace("{n}", &number.to_string()));
            s.tell_console(lang.name);
            news
        };
        // Something is left, even if the question took long.
        let end = end.max(Instant::now() + Duration::from_secs(4));
        self.finish(lang, end.min(until)).await;
        let mut s = self.state.lock();
        let mut answer = self.report(&mut s, lang, true);
        if !news.is_empty() {
            answer.text = format!(
                "In the console since you last looked:\n{}\n{}",
                told(&news, MOST / 4),
                answer.text
            );
        }
        answer
    }

    /// Waits for the end of the agent's code, and for its last message.
    async fn finish(&self, lang: &'static Lang, until: Instant) {
        let mut finished = None;
        while Instant::now() < until {
            {
                let mut s = self.state.lock();
                let console = s.console(lang);
                match &console.run {
                    Some(run) if !run.finished() => {}
                    Some(run) if run.how.is_none() && console.mode != Mode::Ended => {
                        // The message has its own way and may be later, above
                        // all behind a large one.
                        if console.arriving.load(Ordering::SeqCst) {
                            finished = None;
                        }
                        let since = *finished.get_or_insert_with(Instant::now);
                        if since.elapsed() > Duration::from_millis(500) {
                            return;
                        }
                    }
                    _ => return,
                }
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    async fn stop_code(&self, lang: &'static Lang, until: Instant) -> Answer {
        {
            let mut s = self.state.lock();
            if s.consoles
                .get(lang.name)
                .is_none_or(|c| c.mode != Mode::Busy)
            {
                return Answer::new(0, "Nothing is running there.");
            }
            s.console(lang).interrupt(lang.interrupt);
        }
        let until = until.min(Instant::now() + Duration::from_secs(5));
        while self.state.lock().console(lang).mode == Mode::Busy {
            if Instant::now() > until {
                return Answer::new(
                    1,
                    "it does not react. The user can end the console in the page.",
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut s = self.state.lock();
        let mut answer = self.report(&mut s, lang, false);
        answer.text = format!("Interrupted.\n{}", answer.text);
        answer.exit = 0;
        answer
    }

    /// What the agent learns: after its code (`code`), or later.
    fn report(&self, s: &mut State, lang: &'static Lang, code: bool) -> Answer {
        let console = s.console(lang);
        let running = console.run.as_ref().is_some_and(|r| !r.finished());
        let mut lines = vec![];
        if code {
            let text = console.result();
            let cut = middle(&text, MOST);
            if !text.is_empty() {
                lines.push(fenced(&cut));
            }
            if cut.len() < text.len() {
                lines.push(format!("\"ade run {} --all\" gives all of it.", lang.name));
            }
        } else {
            let news = console.news();
            if !news.is_empty() {
                lines.push(told(&news, MOST));
            }
        }
        let mode = console.mode;
        let typing = console.typing;
        let shown = std::mem::take(&mut console.shown);
        let how = console.run.as_ref().and_then(|r| r.how.as_deref());
        // Without its connection it cannot say how it went.
        let unknown = console.lost && how.is_none() && mode != Mode::Ended;
        let failed = code && !running && !unknown && how != Some("ok");
        if console.lost && mode != Mode::Ended {
            lines.push(
                "The console has lost its connection to the panel: nothing more appears there, \
                 and the exit code does not tell of errors."
                    .into(),
            );
        }
        if failed && how == Some("stopped") {
            lines.push(match lang.forgets {
                true => "It was interrupted. Its variables are gone.".into(),
                false => "It was interrupted.".into(),
            });
        }
        let items = &self.core.state().items;
        for id in shown {
            let Some(title) = items.history().get(id).map(|e| short(&e.title, 100)) else {
                continue;
            };
            let see = match items.picture(id) {
                Some(path) => format!(" (picture: {})", path.display()),
                None => String::new(),
            };
            lines.push(format!("In the panel: {title}{see}"));
        }
        if running && mode != Mode::Ended {
            lines.push(format!(
                "Still running. \"ade run {}\" brings the rest.",
                lang.name
            ));
        } else if mode == Mode::Ended {
            lines.push(
                "The console has ended. The next code starts a new one, without the variables."
                    .into(),
            );
        } else if !code {
            lines.push(
                match mode {
                    _ if typing => "The user is typing there.",
                    Mode::Busy => "The console is busy.",
                    _ => "The console is free.",
                }
                .into(),
            );
        }
        if lines.is_empty() {
            lines.push("Done, without output.".into());
        }
        Answer::new(u8::from(failed), lines.join("\n"))
    }
}

impl State {
    /// The console, if it is still the same process.
    fn one(&mut self, name: &str, start: u32) -> Option<&mut Console> {
        self.consoles.get_mut(name).filter(|c| c.start == start)
    }

    /// Only for a console that was started.
    fn console(&mut self, lang: &Lang) -> &mut Console {
        self.consoles
            .get_mut(lang.name)
            .expect("the console was started")
    }

    fn tell_console(&self, name: &str) {
        let Some(console) = self.consoles.get(name) else {
            return;
        };
        let mode = match console.mode {
            Mode::Starting => "starting",
            Mode::Ready => "free",
            Mode::Busy => "busy",
            Mode::Ended => "ended",
        };
        let head = json!({"t": "console", "name": name, "mode": mode, "lost": console.lost});
        self.page.tell(head, &[]);
    }

    /// Everything about the consoles, for a page that connects.
    fn tell_all(&self) {
        for (name, console) in &self.consoles {
            let past = console.term.as_ref().map(Term::past).unwrap_or_default();
            self.page
                .tell(json!({"t": "output", "term": name, "past": true}), &past);
            self.tell_console(name);
        }
    }

    /// Width and height for plots, so that they fit the panel.
    fn plot_size(&self) -> String {
        let screen = self.page.screen();
        let (width, height) = screen.map_or((800, 600), |s| (s.panel_width, s.panel_height));
        let width = width.saturating_sub(32).clamp(300, 1600);
        let height = height
            .saturating_sub(40)
            .clamp(240, 1200)
            .min(width * 3 / 4);
        format!("{width} {height}\n")
    }

    fn tell_plot_size(&self) {
        for console in self.consoles.values() {
            // Renamed, so that it is never read half written.
            let next = console.dir.join("size.tmp");
            let _ = private(&next, self.plot_size().as_bytes())
                .and_then(|()| std::fs::rename(&next, console.dir.join("size")));
        }
    }
}

/// What happened in a console: the person's words, and content.
fn told(parts: &[(bool, String)], most: usize) -> String {
    let count: usize = parts.iter().map(|p| p.1.chars().count()).sum();
    let most = if count > most {
        most / parts.len()
    } else {
        most
    };
    let tell = |(person, text): &(bool, String)| match middle(text, most) {
        text if *person => format!("The user typed:\n{text}"),
        text => fenced(&text),
    };
    parts.iter().map(tell).collect::<Vec<_>>().join("\n")
}

/// What a console has sent, with the data behind it. None if the lengths do
/// not fit.
fn parts(
    title: &str,
    kind: Kind,
    mime: &str,
    data: Vec<(String, usize)>,
    len: usize,
) -> Option<Vec<Part>> {
    let part = |name: String, kind, mime: &str, len| Part {
        name,
        kind,
        mime: mime.into(),
        len,
    };
    let first = data.iter().try_fold(len, |left, d| left.checked_sub(d.1))?;
    let mut parts = vec![part(title.into(), kind, mime, first)];
    parts.extend(data.into_iter().map(|d| part(d.0, Kind::Data, "", d.1)));
    Some(parts)
}

fn middle(text: &str, most: usize) -> String {
    let count = text.chars().count();
    if count <= most {
        return text.into();
    }
    let start: String = text.chars().take(most / 2).collect();
    let end: String = text.chars().skip(count - most / 2).collect();
    format!("{start}\n[… {} letters left out …]\n{end}", count - most)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_help_names_every_language() {
        assert!(MODULE.help.contains(&format!("LANG: {}\n", known())));
    }

    #[test]
    fn data_follows_the_page_only_if_the_lengths_fit() {
        let split = |data: &[(&str, usize)], len| {
            let data = data.iter().map(|(n, l)| (n.to_string(), *l)).collect();
            let parts = parts("p", Kind::Html, "", data, len)?;
            Some(parts.iter().map(|p| (p.kind, p.len)).collect::<Vec<_>>())
        };
        assert_eq!(split(&[], 5), Some(vec![(Kind::Html, 5)]));
        assert_eq!(
            split(&[("a", 2), ("b", 3)], 9),
            Some(vec![(Kind::Html, 4), (Kind::Data, 2), (Kind::Data, 3)])
        );
        assert_eq!(split(&[("a", 6)], 5), None);
        assert_eq!(split(&[("a", usize::MAX), ("b", 2)], 5), None);
    }
}
