//! The consoles of a session, for the page and for `ade run`.

use super::{App, Ask, State, fenced, short};
use crate::console::{Console, Message, Mode, listen};
use crate::lang::{LANGS, Lang};
use crate::term::{Event, Term};
use crate::wire::{Answer, Kind, Part};
use serde_json::json;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// `ade` waits at most 40 seconds for an answer.
const WAIT: Duration = Duration::from_secs(30);
const STARTS: Duration = Duration::from_secs(20);
/// Output beyond this many letters is cut in the middle.
const MOST: usize = 20_000;

fn private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(data)
}

impl App {
    /// The command of a language, if it can be used here.
    fn console_command(&self, lang: &Lang) -> Option<Vec<String>> {
        if let Some(own) = self.consoles.get(lang.name) {
            return Some(own.clone());
        }
        let near = self.folder.join(lang.local);
        if !lang.local.is_empty() && crate::config::installed(&near.to_string_lossy()) {
            return Some(vec![near.to_string_lossy().into_owned()]);
        }
        let command = lang.command.iter().find(|c| crate::config::installed(c))?;
        Some(vec![command.to_string()])
    }

    pub(super) fn console_names(&self) -> Vec<serde_json::Value> {
        LANGS
            .iter()
            .filter(|l| self.console_command(l).is_some())
            .map(|l| json!({"name": l.name, "title": l.title}))
            .collect()
    }

    pub(super) fn start_console(self: &Arc<Self>, s: &mut State, lang: &'static Lang) {
        let old = s.consoles.get(lang.name);
        if old.is_some_and(|c| c.mode != Mode::Ended) {
            return;
        }
        let size = old.map_or((12, 80), |c| c.size);
        s.console_starts += 1;
        let start = s.console_starts;
        let dir = self
            .command
            .with_file_name(format!("{}-{start}", lang.name));
        let mut console = Console::new(dir.clone(), size);
        match self.launch(s, lang, &dir, size, start) {
            Ok(term) => console.term = Some(term),
            Err(why) => {
                console.mode = Mode::Ended;
                console.output(format!("{why}\r\n").as_bytes());
                s.tell(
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
        dir: &Path,
        size: (u16, u16),
        start: u32,
    ) -> Result<Term, String> {
        let mut command = self
            .console_command(lang)
            .ok_or(format!("{} is not installed.", lang.title))?;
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
        private(&dir.join("door"), format!("{port}\n{key}\n").as_bytes()).map_err(text)?;
        private(&dir.join(lang.start.0), lang.start.1.as_bytes()).map_err(text)?;
        let _ = private(&dir.join("size"), s.plot_size().as_bytes());

        let app = self.clone();
        let term = Term::start(
            &command,
            &self.folder,
            &lang.variables(dir),
            size,
            move |event| app.console_event(lang.name, start, event),
        )?;
        let app = self.clone();
        tokio::spawn(listen(listener, key, move |message, body| {
            app.console_message(lang.name, start, message, body)
        }));
        Ok(term)
    }

    fn console_event(&self, name: &'static str, start: u32, event: Event) {
        let mut s = self.state();
        let Some(console) = s.consoles.get_mut(name).filter(|c| c.start == start) else {
            return;
        };
        let before = console.mode;
        match event {
            Event::Output(data) => {
                let shown = console.output(&data);
                if let Some(term) = &mut console.term {
                    term.keep(&shown);
                }
                if !shown.is_empty() {
                    s.tell(json!({"t": "output", "term": name}), &shown);
                }
            }
            Event::Ended(_) => console.ended(),
        }
        if s.consoles.get(name).is_some_and(|c| c.mode != before) {
            s.tell_console(name);
        }
    }

    fn console_message(&self, name: &'static str, start: u32, message: Message, body: Vec<u8>) {
        let mut s = self.state();
        let Some(console) = s.consoles.get_mut(name).filter(|c| c.start == start) else {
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
        let title = super::one_line(&message.name);
        let part = Part {
            name: title.clone(),
            kind,
            mime: mime.into(),
            len: body.len(),
        };
        // More on the same page of plots takes the place of what was there.
        let before = console
            .plot
            .filter(|p| kind == Kind::Image && p.0 == message.page);
        let id = s.history.add(&title, false, vec![part], body);
        if let Some((_, old)) = before {
            s.history.remove(old);
        }
        if let Some(console) = s.consoles.get_mut(name) {
            if kind == Kind::Image {
                console.plot = Some((message.page, id));
            }
            console.shown.retain(|i| before.is_none_or(|b| b.1 != *i));
            console.shown.push(id);
        }
        s.show(id);
    }

    /// `ade run LANG`, with code, or to see what happened.
    pub(super) async fn run(
        self: &Arc<Self>,
        name: &str,
        code: Option<String>,
        how: &str,
    ) -> Answer {
        let begun = Instant::now();
        let Some(lang) = crate::lang::find(name) else {
            return Answer::new(2, format!("there is no console {name}."));
        };
        if self.console_command(lang).is_none() {
            let text = format!("{} is not installed, or not on the path.", lang.title);
            return Answer::new(1, text);
        }
        if let Err(no) = self.may(Ask::Run).await {
            return no;
        }
        match (code, how) {
            (Some(code), _) => self.run_code(lang, &code, begun + WAIT).await,
            (None, "stop") => self.stop_code(lang).await,
            (None, how) => {
                let mut s = self.state();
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

    async fn run_code(self: &Arc<Self>, lang: &'static Lang, code: &str, until: Instant) -> Answer {
        self.start_console(&mut self.state(), lang);
        let starts = Instant::now() + STARTS;
        while self.state().console(lang).mode == Mode::Starting && Instant::now() < starts {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let news = {
            let mut s = self.state();
            s.runs_of_code += 1;
            let number = s.runs_of_code;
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
                        "the console has not started within 20 seconds. The user sees why.",
                    );
                }
                Mode::Ended => {
                    let text = console.news();
                    return Answer::new(
                        1,
                        format!("the console did not start:\n{}", fenced(&text)),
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
        let until = until.max(Instant::now() + Duration::from_secs(4));
        self.finish(lang, until).await;
        let mut s = self.state();
        let mut answer = self.report(&mut s, lang, true);
        if !news.is_empty() {
            let news = middle(&news, MOST / 4);
            answer.text = format!(
                "In the console since you last looked:\n{}\n{}",
                fenced(&news),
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
                let mut s = self.state();
                let console = s.console(lang);
                match &console.run {
                    Some(run) if !run.finished() => {}
                    Some(run) if run.how.is_none() && console.mode != Mode::Ended => {
                        // The message has its own way and may be later.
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

    async fn stop_code(&self, lang: &'static Lang) -> Answer {
        {
            let mut s = self.state();
            if s.consoles
                .get(lang.name)
                .is_none_or(|c| c.mode != Mode::Busy)
            {
                return Answer::new(0, "Nothing is running there.");
            }
            s.interrupt(lang.name);
        }
        let until = Instant::now() + Duration::from_secs(5);
        while self.state().console(lang).mode == Mode::Busy {
            if Instant::now() > until {
                return Answer::new(
                    1,
                    "it does not react. The user can end the console in the page.",
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut s = self.state();
        let mut answer = self.report(&mut s, lang, false);
        answer.text = format!("Interrupted.\n{}", answer.text);
        answer.exit = 0;
        answer
    }

    /// What the agent learns: after its code (`code`), or later.
    fn report(&self, s: &mut State, lang: &'static Lang, code: bool) -> Answer {
        let console = s.console(lang);
        let running = console.run.as_ref().is_some_and(|r| !r.finished());
        let text = if code {
            console.result()
        } else {
            console.news()
        };
        let mut lines = vec![];
        if !text.is_empty() {
            let cut = middle(&text, MOST);
            let more = cut.len() < text.len() && code;
            lines.push(fenced(&cut));
            if more {
                lines.push(format!("\"ade run {} --all\" gives all of it.", lang.name));
            }
        }
        let mode = console.mode;
        let typing = console.typing;
        let shown = std::mem::take(&mut console.shown);
        let failed = code
            && console
                .run
                .as_ref()
                .is_some_and(|r| r.finished() && r.how.as_deref() != Some("ok"));
        let how = console.run.as_ref().and_then(|r| r.how.as_deref());
        if failed && how == Some("stopped") {
            lines.push(match lang.forgets {
                true => "It was interrupted. Its variables are gone.".into(),
                false => "It was interrupted.".into(),
            });
        }
        for id in shown {
            let Some(title) = s.history.get(id).map(|e| short(&e.title, 100)) else {
                continue;
            };
            let see = match self.picture(s, id) {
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

    /// Puts a picture where the agent can look at it.
    pub(super) fn picture(&self, s: &State, id: u64) -> Option<PathBuf> {
        let part = s.history.get(id)?.parts.first()?;
        let end = part
            .mime
            .strip_prefix("image/")
            .filter(|_| part.kind == Kind::Image)?;
        let end = end.split('+').next()?;
        let path = self.command.with_file_name(format!("{id}.{end}"));
        if !path.exists() {
            private(&path, &s.history.body(id)?).ok()?;
        }
        Some(path)
    }

    /// The consoles that are at work.
    pub fn busy(&self) -> Vec<&'static str> {
        let s = self.state();
        let busy = LANGS.iter().filter(|l| {
            let console = s.consoles.get(l.name);
            console.is_some_and(|c| c.mode == Mode::Busy)
        });
        busy.map(|l| l.title).collect()
    }
}

impl State {
    /// Only for a console that was started.
    fn console(&mut self, lang: &Lang) -> &mut Console {
        self.consoles
            .get_mut(lang.name)
            .expect("the console was started")
    }

    /// Interrupts what a console does.
    pub(super) fn interrupt(&mut self, name: &str) {
        let keys = crate::lang::find(name).map_or(&[][..], |l| l.interrupt);
        let Some(console) = self.consoles.get_mut(name) else {
            return;
        };
        // The start file corrects this if the code ends in another way.
        if let Some(run) = console.run.as_mut().filter(|r| !r.finished()) {
            run.how = Some("stopped".into());
        }
        if let Some(term) = &console.term {
            for part in keys {
                term.input(*part);
                term.pause();
            }
        }
    }

    pub(super) fn tell_console(&self, name: &str) {
        let Some(console) = self.consoles.get(name) else {
            return;
        };
        let mode = match console.mode {
            Mode::Starting => "starting",
            Mode::Ready => "free",
            Mode::Busy => "busy",
            Mode::Ended => "ended",
        };
        self.tell(json!({"t": "console", "name": name, "mode": mode}), &[]);
    }

    /// Everything about the consoles, for a page that connects.
    pub(super) fn tell_consoles(&self) {
        for (name, console) in &self.consoles {
            let past = console.term.as_ref().map(Term::past).unwrap_or_default();
            self.tell(json!({"t": "output", "term": name, "past": true}), &past);
            self.tell_console(name);
        }
    }

    /// Width and height for plots, so that they fit the panel.
    fn plot_size(&self) -> String {
        let (width, height) = self.panel().unwrap_or((800, 600));
        let width = width.saturating_sub(32).clamp(300, 1600);
        let height = height
            .saturating_sub(40)
            .clamp(240, 1200)
            .min(width * 3 / 4);
        format!("{width} {height}\n")
    }

    pub(super) fn tell_plot_size(&self) {
        for console in self.consoles.values() {
            // Renamed, so that it is never read half written.
            let next = console.dir.join("size.tmp");
            let _ = private(&next, self.plot_size().as_bytes())
                .and_then(|()| std::fs::rename(&next, console.dir.join("size")));
        }
    }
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
