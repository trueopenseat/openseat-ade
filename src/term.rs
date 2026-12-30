//! A program in a terminal that the ADE owns.

use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// How much output is kept for a page that connects later.
const KEEP: usize = 2 << 20;

pub enum Event {
    Output(Vec<u8>),
    Ended(Option<i32>),
}

enum Order {
    Input(Vec<u8>),
    Resize(u16, u16),
    /// Lets the program read what it got, before more comes.
    Pause,
}

pub struct Term {
    orders: mpsc::UnboundedSender<Order>,
    group: Pid,
    past: VecDeque<u8>,
    cut: bool,
}

impl Term {
    /// Starts a program. `events` is called from its own task.
    pub fn start(
        command: &[String],
        folder: &Path,
        env: &[(&str, std::ffi::OsString)],
        (rows, cols): (u16, u16),
        events: impl Fn(Event) + Send + 'static,
    ) -> Result<Term, String> {
        let text = |e: pty_process::Error| e.to_string();
        let (pty, pts) = pty_process::open().map_err(text)?;
        pty.resize(pty_process::Size::new(rows, cols))
            .map_err(text)?;
        let mut child = pty_process::Command::new(&command[0])
            .args(&command[1..])
            .current_dir(folder)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .spawn(pts)
            .map_err(|e| format!("cannot start {}: {e}", command[0]))?;
        let group = child
            .id()
            .and_then(|id| Pid::from_raw(id as i32))
            .ok_or("the program ended at once")?;
        let (mut from, mut to) = pty.into_split();

        let (orders, mut inbox) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(order) = inbox.recv().await {
                match order {
                    Order::Input(data) => {
                        if to.write_all(&data).await.is_err() {
                            break;
                        }
                    }
                    Order::Pause => tokio::time::sleep(Duration::from_millis(200)).await,
                    Order::Resize(rows, cols) => {
                        let _ = to.resize(pty_process::Size::new(rows, cols));
                    }
                }
            }
        });

        tokio::spawn(async move {
            let mut buffer = vec![0; 32 << 10];
            let mut code = None;
            loop {
                tokio::select! {
                    // Reading fails with EIO when the last program has closed its side.
                    read = from.read(&mut buffer) => match read {
                        Ok(n) if n > 0 => events(Event::Output(buffer[..n].to_vec())),
                        _ => break,
                    },
                    status = child.wait(), if code.is_none() => {
                        code = Some(status.ok().and_then(|s| s.code()));
                        // Something in the background may hold the terminal open.
                        while let Ok(Ok(n)) =
                            tokio::time::timeout(Duration::from_millis(200), from.read(&mut buffer)).await
                        {
                            if n == 0 { break }
                            events(Event::Output(buffer[..n].to_vec()));
                        }
                        break;
                    }
                }
            }
            let code = match code {
                Some(code) => code,
                None => child.wait().await.ok().and_then(|s| s.code()),
            };
            events(Event::Ended(code));
        });

        Ok(Term {
            orders,
            group,
            past: VecDeque::new(),
            cut: false,
        })
    }

    pub fn input(&self, data: impl Into<Vec<u8>>) {
        let _ = self.orders.send(Order::Input(data.into()));
    }

    pub fn pause(&self) {
        let _ = self.orders.send(Order::Pause);
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        let _ = self.orders.send(Order::Resize(rows, cols));
    }

    pub fn keep(&mut self, data: &[u8]) {
        self.past.extend(data);
        let over = self.past.len().saturating_sub(KEEP);
        if over > 0 {
            self.past.drain(..over);
            self.cut = true;
        }
    }

    /// What is kept, from the start of a line.
    pub fn past(&self) -> Vec<u8> {
        let skip = if self.cut {
            self.past
                .iter()
                .position(|b| *b == b'\n')
                .map_or(0, |i| i + 1)
        } else {
            0
        };
        self.past.iter().skip(skip).copied().collect()
    }

    pub fn group(&self) -> Pid {
        self.group
    }
}

/// Ends a program and all that it started: a hang-up, then a kill.
pub async fn end(group: Pid, patience: Duration) {
    if kill_process_group(group, Signal::HUP).is_err() {
        return;
    }
    let start = tokio::time::Instant::now();
    while test_kill_process_group(group).is_ok() {
        if start.elapsed() > patience {
            let _ = kill_process_group(group, Signal::KILL);
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> (Term, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let command = ["sh", "-c", script].map(String::from);
        let term = Term::start(&command, Path::new("/"), &[], (24, 80), move |e| {
            let _ = tx.send(e);
        });
        (term.unwrap(), rx)
    }

    async fn all(rx: &mut mpsc::UnboundedReceiver<Event>) -> (String, Option<i32>) {
        let mut out = vec![];
        loop {
            match rx.recv().await.unwrap() {
                Event::Output(data) => out.extend(data),
                Event::Ended(code) => return (String::from_utf8_lossy(&out).into(), code),
            }
        }
    }

    #[tokio::test]
    async fn a_program_has_a_terminal_and_an_end() {
        let (term, mut rx) = sh("stty size; read x; echo got $x; exit 7");
        term.input("hello\r");
        let (out, code) = all(&mut rx).await;
        assert!(out.contains("24 80") && out.contains("got hello"), "{out}");
        assert_eq!(code, Some(7));
    }

    #[tokio::test]
    async fn a_background_program_does_not_hide_the_end() {
        let (term, mut rx) = sh("sleep 60 & exit 3");
        let result = tokio::time::timeout(Duration::from_secs(5), all(&mut rx)).await;
        assert_eq!(result.unwrap().1, Some(3));
        end(term.group(), Duration::from_millis(100)).await;
    }

    #[tokio::test]
    async fn the_end_reaches_a_stubborn_program() {
        let (term, mut rx) = sh("trap '' HUP; echo ready; while :; do sleep 0.1; done");
        while !matches!(rx.recv().await.unwrap(), Event::Output(d) if d.starts_with(b"ready")) {}
        end(term.group(), Duration::from_millis(200)).await;
        let result = tokio::time::timeout(Duration::from_secs(5), all(&mut rx)).await;
        assert_eq!(result.unwrap().1, None);
    }

    #[tokio::test]
    async fn the_past_starts_at_a_line() {
        let (mut term, _rx) = sh("true");
        term.keep(b"first line\n");
        assert_eq!(term.past(), b"first line\n");
        term.keep(&b"0123456789\n".repeat(KEEP / 11 + 10));
        let past = term.past();
        assert!(past.len() <= KEEP && past.starts_with(b"0123456789\n"));
    }
}
