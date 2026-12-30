//! The folder through which `ade` reaches the program.
//!
//! Files and no socket, because agents may run commands in a sandbox that
//! forbids every socket.

use crate::wire::{Answer, MAX_REQUEST, VERSION, unpack};
use futures_util::StreamExt;
use inotify::{Inotify, WatchMask};
use rustix::fs::{Mode, OFlags};
use serde_json::Value;
use std::future::Future;
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
            .and_then(|mut f| io::Write::write_all(&mut f, script.as_bytes()))?;
        Ok(mailbox)
    }

    pub fn command(&self) -> PathBuf {
        self.dir.join("ade")
    }

    /// Answers requests until the program ends.
    pub async fn serve<F, Fut>(&self, handle: F) -> io::Result<()>
    where
        F: Fn(Value, Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Answer> + Send,
    {
        let inotify = Inotify::init()?;
        inotify.watches().add(&self.dir, WatchMask::MOVED_TO)?;
        let mut events = inotify.into_event_stream(vec![0u8; 4096])?;
        let handle = Arc::new(handle);
        while let Some(event) = events.next().await {
            let Some(name) = event?.name else { continue };
            let Some(id) = name.to_str().and_then(request_id) else {
                continue;
            };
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
        Ok(())
    }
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
    io::Write::write_all(&mut file, data)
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

    #[test]
    fn the_folder_is_private_and_goes_away() {
        let mailbox = Mailbox::create().unwrap();
        let dir = mailbox.dir.clone();
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        drop(mailbox);
        assert!(!dir.exists());
    }
}
