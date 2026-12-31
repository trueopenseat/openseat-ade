//! The folder through which `ade` reaches the program.
//!
//! Files and no socket, because agents may run commands in a sandbox that
//! forbids every socket.

use crate::wire::{Answer, MAX_REQUEST, VERSION, unpack};
use futures_util::{Stream, StreamExt};
use inotify::{EventStream, Inotify, WatchMask};
use rustix::fs::{Mode, OFlags};
use serde_json::Value;
use std::collections::HashSet;
use std::future::Future;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub struct Mailbox {
    pub dir: PathBuf,
}

impl Mailbox {
    /// Makes the folder, private to this user, with the command `ade` in it.
    pub fn create() -> io::Result<Self> {
        let dir = PathBuf::from(format!("/tmp/ade-{}", crate::random_hex(8)));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let mailbox = Mailbox { dir };
        let program = std::env::current_exe()?;
        let script = format!(
            "#!/bin/sh\nexec {} client {} \"$@\"\n",
            quoted(&program)?,
            quoted(&mailbox.dir)?
        );
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(mailbox.command())
            .and_then(|mut f| f.write_all(script.as_bytes()))?;
        Ok(mailbox)
    }

    pub fn command(&self) -> PathBuf {
        self.dir.join("ade")
    }

    /// Answers requests, for as long as it is polled.
    pub async fn serve<F, Fut>(&self, handle: F) -> !
    where
        F: Fn(Value, Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send,
    {
        self.serve_on(watch(&self.dir), handle).await
    }

    /// Looks into the folder after each event. Without events, or when they
    /// fail, it looks now and then: the system has few inotify instances for
    /// each account.
    async fn serve_on<S, E, F, Fut>(&self, events: io::Result<S>, handle: F) -> !
    where
        S: Stream<Item = io::Result<E>> + Unpin,
        F: Fn(Value, Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send,
    {
        let mut events = events.map_err(without_events).ok();
        let handle = Arc::new(handle);
        let mut known = HashSet::new();
        loop {
            // If it cannot be read now, the next look may succeed.
            if let Ok(there) = requests(&self.dir) {
                for id in there.difference(&known) {
                    let base = self.dir.join(id);
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        let answer = match take(&base) {
                            Ok((request, body)) => handle(request, body).await,
                            Err(why) => Answer::new(1, format!("the request was refused: {why}.")),
                        };
                        if let Err(e) = reply(&base, &answer) {
                            eprintln!("openseat-ade: cannot answer the agent: {e}");
                        }
                    });
                }
                known = there;
            }
            let Some(stream) = &mut events else {
                tokio::time::sleep(LOOK).await;
                continue;
            };
            let why = match stream.next().await {
                Some(Ok(_)) => continue,
                Some(Err(why)) => why,
                None => ErrorKind::UnexpectedEof.into(),
            };
            without_events(why);
            events = None;
        }
    }
}

/// How often it looks without inotify. `ade` waits 2 seconds for a sign.
const LOOK: Duration = Duration::from_millis(100);

fn watch(dir: &Path) -> io::Result<EventStream<Vec<u8>>> {
    let inotify = Inotify::init()?;
    inotify.watches().add(dir, WatchMask::MOVED_TO)?;
    inotify.into_event_stream(vec![0; 4096])
}

fn without_events(why: io::Error) {
    // `eprintln!` would end the program when nobody can read this.
    let _ = writeln!(
        io::stderr(),
        "openseat-ade: the system does not say when the agent uses \"ade\" (inotify: {why}). \
         So the program looks ten times a second. Everything works."
    );
}

/// The requests that wait or are being taken.
fn requests(dir: &Path) -> io::Result<HashSet<String>> {
    let mut found = HashSet::new();
    for entry in std::fs::read_dir(dir)? {
        found.extend(
            entry?
                .file_name()
                .to_str()
                .and_then(request_id)
                .map(String::from),
        );
    }
    Ok(found)
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn quoted(path: &Path) -> io::Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| io::Error::other("the path of the program is not UTF-8"))?;
    Ok(format!("'{}'", text.replace('\'', r"'\''")))
}

fn request_id(name: &str) -> Option<&str> {
    let id = name.strip_suffix(".req")?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

/// Acknowledges, reads and deletes a request.
fn take(base: &Path) -> Result<(Value, Vec<u8>), String> {
    let path = base.with_extension("req");
    let _ = write_new(&base.with_extension("ack"), b"");
    let data = read_plain(&path);
    // It may also be a folder; it is ours either way.
    if std::fs::remove_file(&path).is_err() {
        let _ = std::fs::remove_dir_all(&path);
    }
    let data = data?;
    let (head, body) = unpack(&data).ok_or("it has no first line")?;
    let request: Value = serde_json::from_slice(head).map_err(|e| e.to_string())?;
    if request["v"] != VERSION {
        return Err("it has another version".into());
    }
    Ok((request, body.to_vec()))
}

fn read_plain(path: &Path) -> Result<Vec<u8>, String> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = rustix::fs::open(path, flags, Mode::empty()).map_err(|e| e.to_string())?;
    let file = std::fs::File::from(file);
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.uid() != rustix::process::getuid().as_raw() {
        return Err("it is not a plain file of this user".into());
    }
    let mut data = vec![];
    file.take(MAX_REQUEST + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > MAX_REQUEST {
        return Err("it is larger than 32 MB".into());
    }
    Ok(data)
}

fn write_new(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(data)
}

fn reply(base: &Path, answer: &Answer) -> io::Result<()> {
    let next = base.with_extension("tmp2");
    write_new(&next, &serde_json::to_vec(answer)?)?;
    std::fs::rename(next, base.with_extension("ans"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_names_are_requests() {
        assert!(request_id(&format!("{}.req", "a1".repeat(16))).is_some());
        assert!(request_id("../../etc/passwd.req").is_none());
        assert!(request_id(&format!("{}.tmp", "a1".repeat(16))).is_none());
    }

    #[test]
    fn links_folders_and_large_files_are_refused_and_removed() {
        let mailbox = Mailbox::create().unwrap();
        let base = |n: u8| mailbox.dir.join(format!("{n:032x}"));
        std::os::unix::fs::symlink("/etc/hostname", base(1).with_extension("req")).unwrap();
        std::fs::create_dir(base(2).with_extension("req")).unwrap();
        let large = std::fs::File::create(base(3).with_extension("req")).unwrap();
        large.set_len(MAX_REQUEST + 1).unwrap();
        for n in 1..=3 {
            assert!(take(&base(n)).is_err());
            assert!(base(n).with_extension("req").symlink_metadata().is_err());
        }
    }

    /// Starts to wait for requests with these events, and then makes two.
    async fn answers(events: io::Result<Vec<io::Result<()>>>) {
        let mailbox = Mailbox::create().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = calls.clone();
        let serve = mailbox.serve_on(events.map(futures_util::stream::iter), move |_, body| {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async { Answer::new(0, String::from_utf8(body).unwrap()) }
        });
        let ask = async {
            for n in 1..=2 {
                tokio::time::sleep(LOOK * 2).await;
                let base = mailbox.dir.join(format!("{n:032x}"));
                let request = crate::wire::pack(&serde_json::json!({"v": VERSION}), b"hello");
                write_new(&base.with_extension("tmp"), &request).unwrap();
                std::fs::rename(base.with_extension("tmp"), base.with_extension("req")).unwrap();
                while !base.with_extension("ans").exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                assert!(base.with_extension("ack").exists());
                let answer = std::fs::read_to_string(base.with_extension("ans")).unwrap();
                assert!(answer.contains("hello"), "{answer}");
            }
            // It looks a few times more, and answers nothing twice.
            tokio::time::sleep(LOOK * 3).await;
        };
        tokio::select! {
            never = serve => never,
            r = tokio::time::timeout(Duration::from_secs(20), ask) => r.unwrap(),
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn requests_are_answered_without_inotify() {
        let error = || io::Error::from_raw_os_error(24);
        answers(Err(error())).await;
        // It fails later, or says that there is nothing more.
        answers(Ok(vec![Ok(()), Err(error())])).await;
        answers(Ok(vec![])).await;
    }

    /// What cannot be deleted stays in the folder.
    #[tokio::test]
    async fn a_request_that_stays_is_answered_once() {
        let mailbox = Mailbox::create().unwrap();
        let base = mailbox.dir.join("a".repeat(32));
        let stuck = base.with_extension("req");
        std::fs::create_dir_all(stuck.join("inner")).unwrap();
        std::fs::write(stuck.join("inner/file"), "").unwrap();
        let mode = |mode| {
            let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
            std::fs::set_permissions(stuck.join("inner"), mode).unwrap();
        };
        mode(0o500);
        let none: io::Result<futures_util::stream::Empty<io::Result<()>>> =
            Err(ErrorKind::Other.into());
        let serve = mailbox.serve_on(none, |_, _| async { Answer::new(0, "") });
        let look = async {
            while !base.with_extension("ans").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            std::fs::remove_file(base.with_extension("ans")).unwrap();
            std::fs::remove_file(base.with_extension("ack")).unwrap();
            tokio::time::sleep(LOOK * 3).await;
        };
        tokio::select! {
            never = serve => never,
            r = tokio::time::timeout(Duration::from_secs(20), look) => r.unwrap(),
        }
        assert!(stuck.exists() && !base.with_extension("ack").exists());
        mode(0o700);
    }

    #[test]
    fn the_folder_is_private_and_goes_away() {
        let mailbox = Mailbox::create().unwrap();
        let dir = mailbox.dir.clone();
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        drop(mailbox);
        assert!(!dir.exists());
    }
}
