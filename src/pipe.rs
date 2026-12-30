//! A program that is spoken to over its standard input and output, in lines
//! of JSON.

use crate::term::end;
use crate::text::short;
use rustix::process::Pid;
use serde_json::Value;
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// The longest line. A longer one is a mistake, and must not fill the memory.
const LINE: u64 = 16 << 20;
/// How much is kept of what it wrote to its standard error.
const WORDS: usize = 2000;

pub enum Event {
    Message(Value),
    Ended {
        code: Option<i32>,
        /// What it did wrong, or its last words after a failure.
        why: Option<String>,
    },
}

pub struct Pipe {
    pub to: mpsc::UnboundedSender<Value>,
    pub group: Pid,
}

impl Pipe {
    /// Starts a program in a process group of its own. When it ends, or says
    /// something that is no message, the whole group ends. `events` is called
    /// from its own task.
    pub fn start(
        command: &[String],
        folder: &Path,
        env: &[(&str, OsString)],
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Pipe, String> {
        let mut child = tokio::process::Command::new(&command[0])
            .args(&command[1..])
            .current_dir(folder)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", command[0]))?;
        let id = child.id().and_then(|id| Pid::from_raw(id as i32));
        let group = id.ok_or("the program ended at once")?;
        let ends = "all three are piped";
        let mut stdin = child.stdin.take().expect(ends);
        let stdout = child.stdout.take().expect(ends);
        let stderr = child.stderr.take().expect(ends);

        let (to, mut lines) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if stdin
                    .write_all(format!("{line}\n").as_bytes())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        let words = tokio::spawn(last_words(stderr));
        tokio::spawn(async move {
            let wrong = tokio::select! {
                wrong = read(stdout, &events) => wrong,
                // Something in the background may hold the pipe open.
                () = async {
                    let _ = child.wait().await;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                } => None,
            };
            tokio::spawn(end(group, Duration::from_secs(5)));
            let code = child.wait().await.ok().and_then(|s| s.code());
            let words = tokio::time::timeout(Duration::from_millis(200), words).await;
            let words = words.ok().and_then(Result::ok).unwrap_or_default();
            let why = wrong.or_else(|| {
                let code = code.filter(|c| *c != 0 && !words.is_empty())?;
                Some(format!("The agent ended with code {code}: {words}"))
            });
            events(Event::Ended { code, why });
        });
        Ok(Pipe { to, group })
    }
}

/// Reads until the end, or until something is wrong.
async fn read(from: impl AsyncRead + Unpin, events: &impl Fn(Event)) -> Option<String> {
    let mut from = BufReader::new(from);
    let mut line = vec![];
    loop {
        line.clear();
        let mut most = (&mut from).take(LINE + 1);
        if most.read_until(b'\n', &mut line).await.ok()? == 0 {
            return None;
        }
        if line.len() as u64 > LINE {
            return Some("The agent sent a line of more than 16 MB, so it was stopped.".into());
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_slice(&line) else {
            return Some(format!(
                "The agent sent something that is no message, so it was stopped: {}",
                short(String::from_utf8_lossy(&line).trim(), 200)
            ));
        };
        events(Event::Message(message));
    }
}

async fn last_words(mut from: impl AsyncRead + Unpin) -> String {
    let mut words = vec![];
    let mut buffer = [0; 4096];
    while let Ok(n @ 1..) = from.read(&mut buffer).await {
        words.extend_from_slice(&buffer[..n]);
        words.drain(..words.len().saturating_sub(WORDS));
    }
    String::from_utf8_lossy(&words).trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::test_kill_process_group;
    use serde_json::json;

    fn sh(script: &str) -> (Pipe, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let command = ["sh", "-c", script].map(String::from);
        let pipe = Pipe::start(&command, Path::new("/"), &[], move |e| {
            let _ = tx.send(e);
        });
        (pipe.unwrap(), rx)
    }

    async fn all(rx: &mut mpsc::UnboundedReceiver<Event>) -> (Vec<Value>, Option<i32>, String) {
        let mut messages = vec![];
        let limit = Duration::from_secs(20);
        loop {
            match tokio::time::timeout(limit, rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Message(m) => messages.push(m),
                Event::Ended { code, why } => return (messages, code, why.unwrap_or_default()),
            }
        }
    }

    #[tokio::test]
    async fn lines_go_in_and_come_out() {
        let (pipe, mut rx) = sh("read -r x; echo; printf '%s\\n' \"$x\"; echo oh no >&2; exit 7");
        pipe.to.send(json!({"a": "ü\n"})).unwrap();
        let (messages, code, why) = all(&mut rx).await;
        assert_eq!(messages, [json!({"a": "ü\n"})]);
        assert_eq!(code, Some(7));
        assert!(why.contains("oh no"), "{why}");
    }

    #[tokio::test]
    async fn what_is_no_message_ends_it() {
        for script in [
            "echo hello; sleep 60",
            "head -c 17000000 /dev/zero; sleep 60",
        ] {
            let (pipe, mut rx) = sh(script);
            let (messages, _, why) = all(&mut rx).await;
            assert!(messages.is_empty() && why.contains("stopped"), "{why}");
            gone(pipe.group).await;
        }
    }

    async fn gone(group: Pid) {
        for _ in 0..1000 {
            if test_kill_process_group(group).is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("something is left of the group");
    }

    #[tokio::test]
    async fn the_end_takes_its_children_along() {
        let (pipe, mut rx) = sh("sleep 60 & exit 0");
        assert_eq!(all(&mut rx).await.1, Some(0));
        gone(pipe.group).await;
    }
}
