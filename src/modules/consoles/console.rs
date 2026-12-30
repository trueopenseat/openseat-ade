//! A console that the person and the agent share: one process in a terminal.
//!
//! Its start file puts invisible marks into the output, which tell when it is
//! ready and where the agent's code begins and ends.

use crate::term::Term;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Another way to write a mark, for line editors that stumble over the first:
/// U+2063, which is invisible, three times before the word and the name and
/// once after them. In a prompt both would take room; nothing means `ready`.
const SOFT: &[u8] = "\u{2063}\u{2063}\u{2063}".as_bytes();
const SOFT_END: &[u8] = "\u{2063}".as_bytes();
/// Moves the cursor down, in the log only.
const DOWN: &[u8] = b"\x1b[B";
/// The longest name of a mark; typed code is in some.
const MARK_MOST: usize = 1 << 17;
/// Output that is kept for the agent.
const KEEP: usize = 4 << 20;
/// The largest message of a console.
const MESSAGE: u64 = 64 << 20;
/// So many connections to its port are heard at once, until one has the key.
const GUESTS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Starting,
    Ready,
    Busy,
    Ended,
}

/// Code of the agent that was handed to the console.
#[derive(Debug, Default)]
pub struct Run {
    pub number: u32,
    from: Option<usize>,
    to: Option<usize>,
    /// `ok`, `error` or `stopped`, as the console says.
    pub how: Option<String>,
}

impl Run {
    pub fn finished(&self) -> bool {
        self.to.is_some()
    }
}

pub struct Console {
    pub term: Option<Term>,
    pub dir: PathBuf,
    pub mode: Mode,
    /// The person has typed something that is not sent yet.
    pub typing: bool,
    pub run: Option<Run>,
    /// A message has begun, but is not dealt with yet.
    pub arriving: Arc<AtomicBool>,
    /// What appeared in the panel since the agent looked last.
    pub shown: Vec<u64>,
    pub size: (u16, u16),
    /// Tells this process from an earlier one.
    pub start: u32,
    /// The last plot: its page in the console and its entry in the history.
    pub plot: Option<(u64, u64)>,
    /// How its marks begin. The word in it is not known to what a file or a
    /// log prints, so that cannot speak for the person.
    begins: String,
    word: String,
    /// It writes marks in the other way.
    soft: bool,
    held: Vec<u8>,
    log: Vec<u8>,
    /// What was cut from the front of the log.
    cut: usize,
    seen: usize,
    /// Where the last main prompt stands.
    prompt: usize,
    /// Where it stood first, before a line editor drew it again.
    first: Option<usize>,
    /// What was typed is no whole expression yet.
    more: bool,
    /// The keys of an interruption that waits until the agent's code has
    /// begun. Before, they would delete the call that is still to be read.
    late: Keys,
    /// Where the person's line begins, while a prompt waits for one.
    line: Option<usize>,
    /// How many lines the person sent and the console has not taken. It does
    /// so at its next prompts, if no program has read them.
    ahead: usize,
    /// There is such a line at the last prompt. The number changes with each
    /// output.
    pub open: Option<u32>,
    outputs: u32,
    /// It says itself what was typed, with the mark `code`.
    says: bool,
    /// The places of what the person typed and the agent has not seen.
    theirs: Vec<(usize, usize)>,
    /// Its messages do not arrive any more.
    pub lost: bool,
}

/// Keys, with a pause between the parts.
pub type Keys = &'static [&'static str];

impl Console {
    pub fn new(dir: PathBuf, size: (u16, u16), word: &str, soft: bool) -> Self {
        Console {
            term: None,
            dir,
            mode: Mode::Starting,
            typing: false,
            run: None,
            arriving: Arc::default(),
            shown: vec![],
            size,
            start: 0,
            plot: None,
            begins: format!("\x1b]777;ade;{word};"),
            word: format!("{word};"),
            soft,
            held: vec![],
            log: vec![],
            cut: 0,
            seen: 0,
            prompt: 0,
            first: None,
            more: false,
            late: &[],
            line: None,
            ahead: 0,
            open: None,
            outputs: 0,
            says: soft,
            theirs: vec![],
            lost: false,
        }
    }

    /// The agent's code was handed over, and the console has not begun it.
    fn waits(&self) -> bool {
        let run = self.run.as_ref();
        run.is_some_and(|r| r.from.is_none() && !r.finished())
    }

    /// Whether the line that the console takes now is the person's.
    fn take_line(&mut self) -> bool {
        if self.waits() {
            return false;
        }
        let ahead = self.ahead > 0;
        self.ahead = self.ahead.saturating_sub(1);
        ahead
    }

    /// What its start file puts into each mark.
    pub fn word(&self) -> &str {
        self.word.trim_end_matches(';')
    }

    fn end(&self) -> usize {
        self.cut + self.log.len()
    }

    /// Takes output, and gives back what the terminal shows of it.
    pub fn output(&mut self, data: &[u8]) -> Vec<u8> {
        self.held.extend_from_slice(data);
        let mut shown = vec![];
        let begins = self.begins.clone().into_bytes();
        let begins: &[&[u8]] = match self.soft {
            true => &[&begins, SOFT],
            false => &[&begins],
        };
        loop {
            let held = &self.held;
            let Some(at) =
                (0..held.len()).find(|n| begins.iter().any(|b| held[*n..].starts_with(b)))
            else {
                // The start of a mark may stand at the end.
                let part = |n: &usize| {
                    let rest = &held[*n..];
                    begins.iter().any(|b| b.starts_with(rest))
                };
                let from = held.len().saturating_sub(begins[0].len());
                let keep = (from..held.len()).find(part).unwrap_or(held.len());
                let rest = self.held.split_off(keep);
                self.pass(&mut shown);
                self.held = rest;
                break;
            };
            let soft = held[at..].starts_with(SOFT);
            let (after, ends): (usize, &[&[u8]]) = match soft {
                true => (at + SOFT.len(), &[SOFT_END]),
                false => (at + begins[0].len(), &[b"\x07", b"\x1b\\"]),
            };
            let body = &held[after..];
            let end = (0..body.len().min(MARK_MOST)).find_map(|n| {
                let end = ends.iter().find(|e| body[n..].starts_with(e))?;
                Some((n, end.len()))
            });
            let Some((length, end)) = end else {
                let waits = body.len() < MARK_MOST;
                // If it is so long, it is none of ours.
                let rest = self.held.split_off(if waits { at } else { after });
                self.pass(&mut shown);
                self.held = rest;
                if waits {
                    break;
                }
                continue;
            };
            let name = match &body[..length] {
                [] if soft => Some(&b"ready"[..]),
                name if soft => name.strip_prefix(self.word.as_bytes()),
                name => Some(name),
            };
            let Some(name) = name.map(<[u8]>::to_vec) else {
                // Not from its start file.
                let rest = self.held.split_off(after);
                self.pass(&mut shown);
                self.held = rest;
                continue;
            };
            let rest = self.held.split_off(after + length + end);
            self.held.truncate(at);
            self.pass(&mut shown);
            self.held = rest;
            self.mark(&name);
        }
        self.outputs += 1;
        self.open = self.open.map(|_| self.outputs);
        shown
    }

    /// Lets the held text go to the terminal and the log.
    fn pass(&mut self, shown: &mut Vec<u8>) {
        shown.extend_from_slice(&self.held);
        for part in std::mem::take(&mut self.held).split_inclusive(|b| *b == b'\n') {
            self.log.extend_from_slice(part);
            if part.ends_with(b"\n") && !self.says {
                self.line_end();
            }
        }
        // In larger steps, because it moves everything.
        if self.log.len() > KEEP + (KEEP >> 2) {
            let over = self.log.len() - KEEP;
            self.log.drain(..over);
            self.cut += over;
        }
    }

    /// A line end after a prompt: the console has taken a line, or its line
    /// editor goes to a lower row of the same one.
    fn line_end(&mut self) {
        let Some(line) = self.line else {
            return;
        };
        let from = line.saturating_sub(self.cut);
        let mut drawn = draw(&self.log[from..self.log.len() - 1], self.size.1.into());
        // Before Enter, the lower rows can be empty because it clears them.
        let sent = self.ahead > 0 || self.waits();
        let mut lower = drawn.rows.iter().skip(drawn.row + 1);
        if lower.any(|r| !sent || r.iter().any(|c| *c != ' ')) {
            self.log.pop();
            self.log.extend_from_slice(DOWN);
            return;
        }
        self.line = (!self.waits()).then_some(self.end());
        if self.take_line() {
            // In place of all that the line editor has drawn.
            drawn.end();
            self.log.truncate(from);
            self.log.extend(drawn.out.into_bytes());
            self.seen = self.seen.min(line);
            self.theirs.push((line, self.end()));
            self.line = None;
            self.open = None;
            self.mode = Mode::Busy;
        }
    }

    /// Nothing came at this prompt, so a program has taken the lines, and the
    /// console is free. True if that is new.
    pub fn settle(&mut self, output: u32) -> bool {
        let settled = self.open == Some(output);
        if settled {
            self.open = None;
            self.ahead = 0;
            self.mode = Mode::Ready;
        }
        settled
    }

    fn mark(&mut self, name: &[u8]) {
        let end = self.end();
        let run = self.run.as_mut().filter(|r| !r.finished());
        match (name, run) {
            (b"start", Some(run)) => {
                run.from = Some(end);
                self.first = None;
                self.line = None;
                self.open = None;
                self.mode = Mode::Busy;
                let late = std::mem::take(&mut self.late);
                self.press(late);
            }
            (b"more", _) => self.more = true,
            (b"rest", _) => {
                self.line.get_or_insert(end);
            }
            // The prompt for the rest of an expression.
            (b"ready", _) if std::mem::take(&mut self.more) => self.mode = Mode::Busy,
            (b"ready", _) => {
                if self.waits() && self.line.is_none() {
                    // It took the call, and the code has not begun: it failed.
                    if let Some(run) = &mut self.run {
                        run.from = Some(self.seen.min(end));
                        run.to = Some(end);
                        run.how = Some("error".into());
                    }
                    self.late = &[];
                }
                // An empty prompt that is drawn again stands for the old one.
                let old = self.prompt.saturating_sub(self.cut).min(self.log.len());
                let empty = self.mode == Mode::Ready || self.open.is_some();
                let again = empty && !self.typing;
                if again && !self.log[old..].contains(&b'\n') {
                    self.log.truncate(old);
                }
                let end = self.end();
                self.prompt = end;
                self.first.get_or_insert(end);
                // Some line editors draw the prompt again with each letter.
                let call = self.waits() && self.ahead == 0;
                let same = self.line.is_some() && (!self.says || call);
                self.line.get_or_insert(end);
                if !same {
                    self.open = (self.ahead > 0).then_some(self.outputs);
                    self.mode = match self.open {
                        Some(_) => Mode::Busy,
                        None => Mode::Ready,
                    };
                }
                let run = self.run.as_mut().filter(|r| !r.finished());
                if let Some(run) = run.filter(|r| r.from.is_some()) {
                    run.to = Some(end);
                }
            }
            _ => {
                if let Some(code) = name.strip_prefix(b"code;").and_then(unhex) {
                    // In place of all that the line editor has drawn.
                    let first = self.first.take().unwrap_or(end);
                    self.log.truncate(first.saturating_sub(self.cut));
                    self.seen = self.seen.min(first);
                    let known = self.theirs.len();
                    self.theirs.retain(|t| t.1 <= first);
                    let theirs = self.theirs.len() < known || self.take_line();
                    let code = String::from_utf8_lossy(&code)
                        .trim_end()
                        .replace('\n', "\n+ ");
                    self.log.extend(format!("> {code}\n").into_bytes());
                    if theirs {
                        self.theirs.push((first, self.end()));
                    }
                    self.says = true;
                    self.line = None;
                    self.open = None;
                    self.mode = Mode::Busy;
                }
            }
        }
    }

    /// The person types.
    pub fn typed(&mut self, data: &str) {
        if is_answer(data) {
            if let Some(term) = &self.term {
                term.input(data);
            }
            return;
        }
        if data == "\x03" && self.waits() && self.mode == Mode::Busy {
            self.typing = false;
            return self.interrupt(&["\x03"]);
        }
        let sent = data.rfind(['\r', '\n']);
        if sent.is_some() {
            self.ahead += data.matches(['\r', '\n']).count();
            self.open = None;
            if self.mode == Mode::Ready {
                self.mode = Mode::Busy;
            }
        }
        // Ctrl-C clears the line; the prompt may stay as it is.
        self.typing = match sent.max(data.rfind('\x03')) {
            Some(at) => at + 1 < data.len(),
            None => self.typing || !data.is_empty(),
        };
        if let Some(term) = &self.term {
            term.input(data);
        }
    }

    /// Hands over code; its number has been made into a file already.
    pub fn start_run(&mut self, number: u32, call: &str) {
        self.run = Some(Run {
            number,
            ..Run::default()
        });
        self.mode = Mode::Busy;
        self.late = &[];
        if let Some(term) = &self.term {
            term.input(format!("{call}\r"));
        }
    }

    /// Interrupts what it does, or the agent's code as soon as that begins.
    pub fn interrupt(&mut self, keys: Keys) {
        // A second one does not wait: perhaps the code never begins.
        let waits = self.waits() && self.mode == Mode::Busy && self.late.is_empty();
        // The start file corrects this if the code ends in another way.
        if let Some(run) = self.run.as_mut().filter(|r| !r.finished()) {
            run.how = Some("stopped".into());
        }
        if waits {
            self.late = keys;
        } else {
            self.late = &[];
            self.press(keys);
        }
    }

    fn press(&self, keys: Keys) {
        if let Some(term) = &self.term {
            for part in keys {
                term.input(*part);
                term.pause();
            }
        }
    }

    pub fn ended(&mut self) {
        self.mode = Mode::Ended;
        self.typing = false;
        self.open = None;
        let end = self.end();
        if let Some(run) = self.run.as_mut().filter(|r| !r.finished()) {
            run.from.get_or_insert(end);
            run.to = Some(end);
        }
    }

    fn plain(&self, from: usize, to: usize) -> String {
        let at = |n: usize| n.saturating_sub(self.cut).min(self.log.len());
        let text = plain(
            &self.log[at(from)..at(to).max(at(from))],
            self.size.1.into(),
        );
        if from < self.cut {
            format!("[the beginning is no longer there]\n{text}")
        } else {
            text
        }
    }

    /// What happened since the agent looked last, in parts: whether the
    /// person typed it, and the text.
    pub fn news(&mut self) -> Vec<(bool, String)> {
        // An empty prompt is no news.
        let empty = (self.mode == Mode::Ready || self.open.is_some()) && !self.typing;
        let end = if empty { self.prompt } else { self.end() };
        let mut at = self.seen.min(end);
        let mut parts: Vec<(bool, String)> = vec![];
        let mut add = |person: bool, from: usize, to: usize| {
            let text = self.plain(from, to);
            let text = text.trim_end().trim_matches('\n');
            match parts.last_mut() {
                _ if text.is_empty() => {}
                Some(last) if last.0 == person => last.1 += &format!("\n{text}"),
                _ => parts.push((person, text.into())),
            }
        };
        for &(from, to) in &self.theirs {
            // What was cut off in between is gone.
            if from >= at.max(self.cut) && to <= end {
                add(false, at, from);
                add(true, from, to);
                at = to;
            }
        }
        add(false, at, end);
        self.theirs.retain(|t| t.1 > end);
        self.seen = end;
        parts
    }

    /// What the last code of the agent has printed until now.
    pub fn result(&mut self) -> String {
        let end = self.end();
        let Some(run) = &self.run else {
            return String::new();
        };
        let from = run.from.unwrap_or(end);
        let to = run.to.unwrap_or(end);
        self.seen = self.seen.max(to);
        self.plain(from, to).trim_end().into()
    }
}

/// Whether the terminal itself has sent this, because the console asked for
/// its colours or the place of the cursor.
fn is_answer(data: &str) -> bool {
    let body = |start: &str| data.strip_prefix(start);
    let numbers = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit() || b";?>$".contains(&b))
    };
    body("\x1b]").is_some()
        || body("\x1bP").is_some()
        || body("\x1b[").is_some_and(|s| {
            matches!(s, "I" | "O") || s.strip_suffix(['R', 'c', 'n', 'y']).is_some_and(numbers)
        })
}

fn unhex(text: &[u8]) -> Option<Vec<u8>> {
    let digit = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
    let pair = |p: &[u8]| Some(digit(p[0])? << 4 | digit(*p.get(1)?)?);
    text.chunks(2).map(pair).collect()
}

/// The text that a terminal of this width shows, without colours, and with
/// corrections of the line editor carried out.
fn plain(data: &[u8], width: usize) -> String {
    let mut drawn = draw(data, width);
    drawn.out.extend(drawn.rows.concat());
    drawn.out
}

/// What a terminal shows: the lines that have ended, and the last one, which
/// can fill several rows.
struct Drawn {
    out: String,
    rows: Vec<Vec<char>>,
    row: usize,
    column: usize,
}

impl Drawn {
    fn end(&mut self) {
        self.out.extend(self.rows.concat());
        self.out.truncate(self.out.trim_end_matches(' ').len());
        self.out.push('\n');
        self.rows = vec![vec![]];
        (self.row, self.column) = (0, 0);
    }

    fn down(&mut self) {
        self.row += 1;
        if self.row == self.rows.len() {
            self.rows.push(vec![]);
        }
    }

    /// A control sequence that ends with this letter.
    fn control(&mut self, number: &str, end: char, width: usize) {
        let n = number.parse::<usize>().unwrap_or(0);
        let rows = self.rows.len();
        let row = &mut self.rows[self.row];
        let at = self.column.min(row.len());
        // After the last letter of a row, the cursor still stands on it.
        let column = self.column.min(width.saturating_sub(1));
        match end {
            'K' if n == 0 => row.truncate(at),
            'J' if n == 0 => {
                row.truncate(at);
                self.rows.truncate(self.row + 1);
            }
            'J' if n > 1 => {
                self.rows = vec![vec![]];
                self.row = 0;
            }
            'H' if number.is_empty() => (self.row, self.column) = (0, 0),
            'A' => self.row = self.row.saturating_sub(n.max(1)),
            'B' if self.row + 1 < rows => self.row += 1,
            'C' => self.column = (column + n.clamp(1, width)).min(width - 1),
            'D' => self.column = column.saturating_sub(n.max(1)),
            '@' => {
                row.splice(at..at, std::iter::repeat_n(' ', n.clamp(1, width)));
                row.truncate(width);
            }
            'P' => {
                row.drain(at..(at + n.clamp(1, width)).min(row.len()));
            }
            _ => {}
        }
    }
}

fn draw(data: &[u8], width: usize) -> Drawn {
    let text = String::from_utf8_lossy(data);
    let mut d = Drawn {
        out: String::new(),
        rows: vec![vec![]],
        row: 0,
        column: 0,
    };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => d.end(),
            '\r' => d.column = 0,
            '\x08' => d.control("", 'D', width),
            '\x1b' => match chars.next() {
                Some('[') => {
                    let mut number = String::new();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            d.control(&number, c, width);
                            break;
                        }
                        number.push(c);
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || c == '\x1b' && chars.next_if_eq(&'\\').is_some() {
                            break;
                        }
                    }
                }
                _ => {}
            },
            c if c.is_control() && c != '\t' => {}
            c => {
                if d.column >= width {
                    d.down();
                    d.column = 0;
                }
                let row = &mut d.rows[d.row];
                if row.len() <= d.column {
                    row.resize(d.column + 1, ' ');
                }
                row[d.column] = c;
                d.column += 1;
            }
        }
    }
    d
}

/// What the start file of a console sends.
#[derive(Debug, Deserialize)]
pub struct Message {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub page: u64,
    #[serde(default)]
    pub how: String,
    /// Only for plots, if they are no PNG.
    #[serde(default)]
    pub mime: String,
    /// Only for a page: names and lengths of the data that stands behind it.
    #[serde(default)]
    pub data: Vec<(String, usize)>,
}

/// Waits for the console, checks its key, and passes its messages on. The
/// form is that of a nanomessage pair over TCP. `arriving` is true from the
/// first bytes of a message until it was passed on.
pub async fn listen(
    listener: TcpListener,
    key: String,
    arriving: Arc<AtomicBool>,
    tell: impl Fn(Message, Vec<u8>),
) {
    let Some(mut stream) = greeted(listener, key).await else {
        return;
    };
    while stream.peek(&mut [0]).await.is_ok_and(|n| n > 0) {
        arriving.store(true, Ordering::SeqCst);
        let Some(message) = receive(&mut stream, MESSAGE).await else {
            break;
        };
        let Some((head, body)) = crate::wire::unpack(&message) else {
            break;
        };
        let Ok(head) = serde_json::from_slice(head) else {
            break;
        };
        tell(head, body.to_vec());
        arriving.store(false, Ordering::SeqCst);
    }
    arriving.store(false, Ordering::SeqCst);
}

/// The first one with the key. Others on this computer can connect too, and
/// must not hold it up by saying nothing.
async fn greeted(listener: TcpListener, key: String) -> Option<TcpStream> {
    let key: Arc<str> = key.into();
    let mut guests = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            guest = listener.accept(), if guests.len() < GUESTS => {
                let (stream, _) = guest.ok()?;
                let key = key.clone();
                let time = std::time::Duration::from_secs(5);
                guests.spawn(async move { tokio::time::timeout(time, greet(stream, &key)).await });
            }
            Some(guest) = guests.join_next() => {
                if let Ok(Ok(Some(stream))) = guest {
                    return Some(stream);
                }
            }
        }
    }
}

const GREETING: [u8; 8] = [0, b'S', b'P', 0, 0, 0x10, 0, 0];

async fn greet(mut stream: TcpStream, key: &str) -> Option<TcpStream> {
    stream.write_all(&GREETING).await.ok()?;
    let mut theirs = [0; 8];
    stream.read_exact(&mut theirs).await.ok()?;
    if theirs != GREETING {
        return None;
    }
    let given = receive(&mut stream, 256).await?;
    crate::server::same(&String::from_utf8_lossy(&given), key).then_some(stream)
}

async fn receive(stream: &mut TcpStream, most: u64) -> Option<Vec<u8>> {
    let length = stream.read_u64().await.ok().filter(|n| *n <= most)?;
    let mut data = vec![];
    let read = stream.take(length).read_to_end(&mut data).await.ok()?;
    (read as u64 == length).then_some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn console() -> Console {
        Console::new("/".into(), (24, 80), "w", false)
    }

    impl Console {
        /// All parts as one text.
        fn all_news(&mut self) -> String {
            let parts: Vec<_> = self.news().into_iter().map(|p| p.1).collect();
            parts.join("\n")
        }
    }

    #[tokio::test]
    async fn an_interruption_waits_until_the_code_has_begun() {
        use crate::term::Event;
        // It reads nothing for a moment, as a console that is still at work.
        let script = "echo up; sleep 0.3; read x; echo \"got $x\"; exec sleep 60";
        let command = ["sh", "-c", script].map(String::from);
        for typed in [false, true] {
            let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let term = Term::start(&command, "/".as_ref(), &[], (24, 80), move |e| {
                let _ = tell.send(e);
            });
            let mut c = console();
            c.term = Some(term.unwrap());
            c.output(b"\x1b]777;ade;w;ready\x07> ");
            let mut all = String::new();
            // The terminal shows it as ^C, also where the signal is ignored.
            while !all.contains("^C") {
                let Some(Event::Output(data)) = heard.recv().await else {
                    panic!("it has ended: {all}");
                };
                let before = all.contains("up");
                all += &String::from_utf8_lossy(&data);
                if !before && all.contains("up") {
                    c.start_run(1, "call");
                    match typed {
                        true => c.typed("\x03"),
                        false => c.interrupt(&["\x03"]),
                    }
                }
                if all.contains("got call") {
                    c.output(b"\x1b]777;ade;w;start\x07");
                }
            }
            assert!(all.contains("got call"), "{all}");
            assert_eq!(c.run.unwrap().how.as_deref(), Some("stopped"));
            crate::term::end(c.term.unwrap().group(), std::time::Duration::ZERO).await;
        }
    }

    #[test]
    fn a_line_that_was_typed_ahead_keeps_it_busy() {
        let ready = b"\x1b]777;ade;w;ready\x07> ";
        let mut c = console();
        c.output(ready);
        c.start_run(1, "call");
        c.output(b"call\r\n\x1b]777;ade;w;start\x07");
        c.typed("a\rb\r");
        c.output(b"a\r\nb\r\n");
        for line in ["a", "b"] {
            c.output(ready);
            assert!(c.run.as_ref().unwrap().finished());
            assert_eq!(c.mode, Mode::Busy);
            let open = c.open.unwrap();
            c.output(format!("{line}\r\nout\r\n").as_bytes());
            assert!(!c.settle(open));
            assert_eq!(c.mode, Mode::Busy);
        }
        c.output(ready);
        assert_eq!(c.mode, Mode::Ready);
        c.result();
        let parts = c.news();
        let parts: Vec<_> = parts.iter().map(|p| (p.0, p.1.as_str())).collect();
        let (a, b) = ((true, "> a"), (true, "> b"));
        assert_eq!(parts, [a, (false, "out"), b, (false, "out")]);
    }

    #[test]
    fn a_line_that_is_drawn_again_is_one() {
        let mut c = console();
        c.output(b"\x1b]777;ade;w;ready\x07> ");
        c.typed("f()\r");
        c.output(b"f(\r\x1b]777;ade;w;ready\x07> f()\r\n");
        assert_eq!(c.mode, Mode::Busy);
        assert_eq!(c.news(), [(true, "> f()".into())]);
    }

    #[test]
    fn a_call_that_is_being_drawn_is_not_free() {
        let mut c = console();
        c.output(b"\x1b]777;ade;w;ready\x07> ");
        c.start_run(1, "f()");
        for part in ["f", "f(", "f()"] {
            c.output(format!("\x1b[2D\x1b]777;ade;w;ready\x07> {part}").as_bytes());
            assert_eq!(c.mode, Mode::Busy);
        }
        // It could not be called, so nothing is left that could begin.
        c.interrupt(&["\x03"]);
        c.output(b"\n\rno f\r\n\x1b]777;ade;w;ready\x07> ");
        assert_eq!(c.mode, Mode::Ready);
        let run = c.run.as_ref().unwrap();
        assert_eq!((run.finished(), run.how.as_deref()), (true, Some("error")));
        assert!(c.late.is_empty());
        assert!(c.result().ends_with("f()\nno f"));
        // Later code of the person is theirs again.
        c.typed("1\r");
        assert!(!c.waits());
        c.output(b"1\r\n");
        assert_eq!(c.news(), [(true, "> 1".into())]);
    }

    #[test]
    fn nor_where_the_console_says_what_was_typed() {
        let ready = b"\x1b]777;ade;w;ready\x07> ";
        let mut c = console();
        c.output(ready);
        c.typed("1\r");
        c.output(b"1\r\n\x1b]777;ade;w;code;31\x07");
        c.output(ready);
        c.start_run(1, "f()");
        c.output(ready);
        assert_eq!(c.mode, Mode::Busy);
        c.output(b"f()\r\n\x1b]777;ade;w;code;662829\x07no f\r\n");
        c.output(ready);
        assert_eq!(c.mode, Mode::Ready);
        assert_eq!(c.news()[0], (true, "> 1".into()));
    }

    #[test]
    fn a_line_that_a_program_took_does_not() {
        let mut c = console();
        c.output(b"\x1b]777;ade;w;ready\x07> ");
        c.typed("ask()\r");
        c.output(b"ask()\r\n? ");
        c.typed("me\r");
        c.output(b"me\r\nhello me\r\n\x1b]777;ade;w;ready\x07> ");
        assert_eq!(c.mode, Mode::Busy);
        let open = c.open.unwrap();
        assert!(c.settle(open));
        assert_eq!(c.mode, Mode::Ready);
        // What a program prints at the prompt is not the person's.
        c.output(b"The user says yes\r\n");
        let theirs: Vec<_> = c.news().into_iter().filter(|p| p.0).collect();
        assert_eq!(theirs, [(true, "> ask()".into())]);
    }

    #[test]
    fn output_cannot_make_marks() {
        let hostile = [
            "\x1b]777;ade;code;796573\x07",
            "\x1b]777;ade;x;code;796573\x07",
            "\u{2063}\u{2063}\u{2063}code;796573\u{2063}",
            "\u{2063}\u{2063}\u{2063}w;code;796573\u{2063}",
            "\x1b]777;ade;ready\x07",
            "\u{2063}\u{2063}\u{2063}\u{2063}",
        ];
        for text in hostile {
            let mut c = console();
            c.output(b"\x1b]777;ade;w;ready\x07> ");
            c.typed("print(file)\r");
            c.output(format!("print(file)\r\nbefore\r\n{text}after\r\n").as_bytes());
            assert_eq!(c.mode, Mode::Busy, "{text:?}");
            let news = c.news();
            assert_eq!(news[0], (true, "> print(file)".into()));
            assert!(!news[1].0 && news[1].1.starts_with("before\n"), "{news:?}");
            assert_eq!(news.len(), 2);
        }
        // Where the other form is used, a name needs the word too.
        let mut c = Console::new("/".into(), (24, 80), "w", true);
        c.output("\u{2063}\u{2063}\u{2063}\u{2063}> ".as_bytes());
        c.typed("f\r");
        c.output(format!("f\r\n{}", hostile[2]).as_bytes());
        assert!(c.news().iter().all(|p| !p.0));
    }

    /// What Python's line editor really sends in 20 columns.
    #[test]
    fn a_line_that_is_wider_than_the_console_is_one() {
        let right = |n: usize| "\x1b[C".repeat(n);
        let long = "a = \"0123456789a \rbcdefghijkl\"";
        let whole = "a = \"0123456789abcdefghijkl\"";
        let lines = [
            (format!("{long}\r\n"), whole.to_string()),
            // All at once, and just as wide as the console.
            (
                format!("a = \"0123456789\" \r\x1b[A{}\x1b[K\"\r\n", right(19)),
                "a = \"0123456789\"".into(),
            ),
            // Enter in the first row, after a letter was put in there.
            (
                format!(
                    "{long}\x1b[A\r{}Z = \"0123456789a\x1b[1@b\x1b[A{}\r\n\r\r\n",
                    right(5),
                    right(4)
                ),
                "aZ = \"0123456789abcdefghijkl\"".into(),
            ),
            // The screen was cleared.
            (
                format!("{long}\x1b[H\x1b[2J\x1b]777;ade;w;ready\x07>>> {whole}\r\n"),
                whole.into(),
            ),
        ];
        for (drawn, whole) in lines {
            let mut c = Console::new("/".into(), (24, 20), "w", false);
            c.output(b"\x1b]777;ade;w;ready\x07>>> ");
            c.typed("a line\r");
            c.output(drawn.as_bytes());
            assert_eq!(c.mode, Mode::Busy);
            // It stays what it is if the console gets another width.
            c.size.1 = 33;
            c.output(b"out\r\n");
            let news = [(true, format!(">>> {whole}")), (false, "out".into())];
            assert_eq!(c.news(), news, "{drawn:?}");
        }
        // Taken back into the first row, over a row that is empty then.
        let mut c = Console::new("/".into(), (24, 20), "w", false);
        c.output(b"\x1b]777;ade;w;ready\x07>>> ");
        c.typed("a line");
        let back = format!("\x08\x1b[K\r\x1b[K\x1b[A{}\x1b[K", right(19));
        let drawn = format!("a = \"0123456789a \rb{back}\r\n\r\x1b[K\x1b[A{}", right(19));
        c.output(drawn.as_bytes());
        c.typed("\r");
        c.output(b"\"\r\n");
        assert_eq!(c.news(), [(true, ">>> a = \"0123456789\"".into())]);
    }

    #[tokio::test]
    async fn a_second_interruption_does_not_wait() {
        let mut c = console();
        c.output(b"\x1b]777;ade;w;ready\x07> ");
        c.start_run(1, "f()");
        c.interrupt(&["\x03"]);
        assert_eq!(c.late.len(), 1);
        c.interrupt(&["\x03"]);
        assert!(c.late.is_empty());
    }

    #[test]
    fn marks_never_show_wherever_they_are_split() {
        let data = b"a\x1b]777;ade;w;ready\x1b\\> \x1b]0;title\x07b\x1b[1mc";
        for size in 1..data.len() {
            let mut c = console();
            let shown: Vec<u8> = data.chunks(size).flat_map(|d| c.output(d)).collect();
            assert_eq!(shown, b"a> \x1b]0;title\x07b\x1b[1mc", "in steps of {size}");
            assert_eq!(c.mode, Mode::Ready);
        }
    }

    #[test]
    fn the_soft_mark_works_as_well() {
        let data = "a\r\n\u{2063}\u{2063}\u{2063}\u{2063}iex> ".as_bytes();
        for size in 1..data.len() {
            let mut c = Console::new("/".into(), (24, 80), "w", true);
            let shown: Vec<u8> = data.chunks(size).flat_map(|d| c.output(d)).collect();
            assert_eq!(shown, b"a\r\niex> ", "in steps of {size}");
            assert_eq!((c.mode, c.all_news().as_str()), (Mode::Ready, "a"));
        }
    }

    #[test]
    fn a_run_ends_with_the_prompt_after_its_end() {
        let mut c = console();
        c.output(b"\x1b]777;ade;w;ready\x07> ");
        c.start_run(1, ".ade(1)");
        c.output(b".ade(1)\r\n\x1b]777;ade;w;start\x07> log(-1)\r\n[1] NaN\r\n");
        assert!(!c.run.as_ref().unwrap().finished());
        c.output(b"Warning message:\r\nNaNs produced\r\n\x1b]777;ade;w;ready\x07> ");
        assert!(c.run.as_ref().unwrap().finished());
        assert_eq!(
            c.result(),
            "> log(-1)\n[1] NaN\nWarning message:\nNaNs produced"
        );
        assert_eq!(c.all_news(), "");
        c.typed("x <- 1\r");
        c.output(b"x <- 1\r\n\x1b]777;ade;w;ready\x07> ");
        assert_eq!(c.all_news(), "> x <- 1");
    }

    #[test]
    fn a_drawn_again_prompt_is_not_free_while_the_person_types() {
        let mut c = console();
        c.output(b"\x1b]777;ade;w;ready\x07> ");
        c.typed("mea");
        c.output(b"mea\r\x1b]777;ade;w;ready\x07> mea");
        assert!(c.typing);
        c.typed("n(1)\r");
        assert_eq!((c.typing, c.mode), (false, Mode::Busy));
        // Typed ahead, before the console is ready again.
        c.typed("y");
        c.output(b"\r\n\x1b]777;ade;w;ready\x07> y");
        assert_eq!((c.typing, c.mode), (true, Mode::Ready));
        c.typed("\x03");
        assert!(!c.typing);
    }

    #[test]
    fn typed_code_stands_for_what_the_editor_drew() {
        let mut c = console();
        c.output(b"\x1b]777;ade;w;ready\x07In [1]: ");
        c.typed("\x1b[3;9R");
        assert!(!c.typing);
        c.typed("1+1\r");
        // The prompt is drawn once more after Enter.
        c.output(b"\x1b[2D\x1b[J\x1b]777;ade;w;ready\x07In [1]: 1+1\r\n");
        c.output(b"\x1b]777;ade;w;code;312b31\x07");
        assert_eq!(c.mode, Mode::Busy);
        c.output(b"Out[1]: 2\r\n\x1b]777;ade;w;ready\x07In [2]: ");
        let news = [(true, "> 1+1".into()), (false, "Out[1]: 2".into())];
        assert_eq!(c.news(), news);
    }

    #[test]
    fn corrections_are_carried_out() {
        assert_eq!(plain(b"meen\x08\x08an\x1b[K\n", 80), "mean\n");
        assert_eq!(plain(b"\x1b[31mred\x1b[0m 50%\r100%\n", 80), "100%50%\n");
        // The line editor goes on in the next row with a blank and a return.
        assert_eq!(plain(b"abcde \rfgh\n", 5), "abcdefgh\n");
    }

    #[tokio::test]
    async fn only_the_right_key_is_heard() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(listen(
            listener,
            "right".into(),
            Arc::default(),
            move |m, body| {
                let _ = tell.send((m.name, body));
            },
        ));
        let frame = |b: &[u8]| [&(b.len() as u64).to_be_bytes()[..], b].concat();
        let message = frame(b"{\"kind\":\"plot\",\"name\":\"n\"}\nxyz");
        for key in ["wrong", "right"] {
            let mut s = TcpStream::connect(address).await.unwrap();
            let all = [&GREETING[..], &frame(key.as_bytes()), &message].concat();
            s.write_all(&all).await.unwrap();
            if key == "wrong" {
                let mut rest = vec![];
                let _ = s.read_to_end(&mut rest).await;
                assert!(heard.try_recv().is_err());
            } else {
                assert_eq!(heard.recv().await.unwrap(), ("n".into(), b"xyz".to_vec()));
                // Too large: the connection ends before the content is read.
                s.write_all(&(MESSAGE + 1).to_be_bytes()).await.unwrap();
                assert!(heard.recv().await.is_none());
            }
        }
    }
}
