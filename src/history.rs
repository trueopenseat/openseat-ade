//! What was shown and given in a folder, also in earlier sessions.
//!
//! One file for each entry: a line of JSON, then the content.

use crate::wire::{Kind, Part, VERSION, pack, unpack};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The oldest entries go when there are more, or when they weigh more.
const ENTRIES: usize = 500;
const SIZE: u64 = 500 << 20;
/// Pages with data are large and come often while the agent tries things. So
/// that they do not push out all else, they have a limit of their own.
const DATA: u64 = 200 << 20;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Head {
    v: u32,
    folder: String,
    session: String,
    /// A file to download, not something for the panel.
    give: bool,
    title: String,
    parts: Vec<Part>,
}

#[derive(Debug)]
pub struct Entry {
    /// Microseconds since 1970, so it also tells the time and the order.
    pub id: u64,
    pub give: bool,
    pub title: String,
    pub parts: Vec<Part>,
    /// From this run of the program.
    pub own: bool,
    size: u64,
    /// Only if it could not be written to the disk.
    held: Option<Vec<u8>>,
}

pub struct History {
    dir: PathBuf,
    folder: String,
    session: String,
    entries: Vec<Entry>,
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_micros() as u64
}

/// FNV-1a. Folders with the same number are told apart by their name inside.
fn number(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

impl History {
    pub fn open(base: &Path, folder: &Path) -> Self {
        let folder = folder.to_string_lossy().into_owned();
        let mut history = History {
            dir: base.join(format!("{:016x}", number(&folder))),
            folder,
            session: crate::random_hex(16),
            entries: vec![],
        };
        history.refresh();
        history
    }

    /// Reads what another session in this folder has added or deleted.
    pub fn refresh(&mut self) {
        let mut found: Vec<u64> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| f.file_name().to_str()?.strip_suffix(".item")?.parse().ok())
            .collect();
        found.sort_unstable();
        self.entries
            .retain(|e| e.held.is_some() || found.binary_search(&e.id).is_ok());
        for id in found {
            if self.get(id).is_none()
                && let Some(entry) = self.load(id)
            {
                self.entries.push(entry);
            }
        }
        self.entries.sort_by_key(|e| e.id);
    }

    fn path(&self, id: u64) -> PathBuf {
        self.dir.join(format!("{id}.item"))
    }

    fn load(&self, id: u64) -> Option<Entry> {
        let file = std::fs::File::open(self.path(id)).ok()?;
        let size = file.metadata().ok()?.len();
        let mut line = vec![];
        BufReader::new(file)
            .take(1 << 20)
            .read_until(b'\n', &mut line)
            .ok()?;
        let head: Head = serde_json::from_slice(&line).ok()?;
        // Half written entries do not have their full size.
        let whole = line.len() + head.parts.iter().map(|p| p.len).sum::<usize>();
        if head.v != VERSION || head.folder != self.folder || whole as u64 != size {
            return None;
        }
        Some(Entry {
            id,
            give: head.give,
            title: head.title,
            parts: head.parts,
            own: head.session == self.session,
            size,
            held: None,
        })
    }

    pub fn add(&mut self, title: &str, give: bool, parts: Vec<Part>, body: Vec<u8>) -> u64 {
        let head = Head {
            v: VERSION,
            folder: self.folder.clone(),
            session: self.session.clone(),
            give,
            title: title.into(),
            parts: parts.clone(),
        };
        let last = self.entries.last().map_or(0, |e| e.id);
        let mut id = now().max(last + 1);
        let saved = serde_json::to_value(head)
            .map_err(io::Error::other)
            .and_then(|head| self.save(&mut id, &pack(&head, &body)));
        if let Err(e) = &saved {
            eprintln!("openseat-ade: the history cannot be saved: {e}");
        }
        self.entries.push(Entry {
            id,
            give,
            title: title.into(),
            parts,
            own: true,
            size: body.len() as u64,
            held: saved.is_err().then_some(body),
        });
        self.prune();
        id
    }

    fn save(&self, id: &mut u64, data: &[u8]) -> io::Result<()> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        loop {
            let path = self.path(*id);
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path);
            match file {
                // Another session was as fast.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => *id += 1,
                Err(e) => return Err(e),
                Ok(mut file) => {
                    return file.write_all(data).inspect_err(|_| {
                        let _ = std::fs::remove_file(&path);
                    });
                }
            }
        }
    }

    fn prune(&mut self) {
        self.shrink(DATA, |e| e.parts.iter().any(|p| p.kind == Kind::Data));
        self.shrink(SIZE, |_| true);
    }

    /// Removes the oldest of these entries, but never the newest.
    fn shrink(&mut self, most: u64, which: fn(&Entry) -> bool) {
        let found = self.entries.iter().filter(|e| which(e));
        let found: Vec<_> = found.map(|e| (e.id, e.size)).collect();
        let mut count = found.len();
        let mut size: u64 = found.iter().map(|e| e.1).sum();
        for (id, weight) in found {
            if count <= ENTRIES && (count <= 1 || size <= most) {
                break;
            }
            count -= 1;
            size -= weight;
            self.remove(id);
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.entries.retain(|e| e.id != id);
        if let Err(e) = std::fs::remove_file(self.path(id))
            && e.kind() != ErrorKind::NotFound
        {
            eprintln!("openseat-ade: cannot delete an entry of the history: {e}");
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn body(&self, id: u64) -> Option<Vec<u8>> {
        let entry = self.get(id)?;
        if let Some(body) = &entry.held {
            return Some(body.clone());
        }
        let data = std::fs::read(self.path(id)).ok()?;
        unpack(&data).map(|(_, body)| body.to_vec())
    }

    /// Entries whose name has all the words. `all` adds earlier sessions.
    pub fn find(&self, words: &str, all: bool) -> Vec<&Entry> {
        let words = words.to_lowercase();
        let fits = |e: &&Entry| {
            let title = e.title.to_lowercase();
            (all || e.own) && words.split_whitespace().all(|w| title.contains(w))
        };
        self.entries.iter().filter(fits).collect()
    }

    /// One entry by number or name; of several, the newest.
    pub fn pick(&self, name: &str, all: bool) -> Option<&Entry> {
        let seen = || self.entries.iter().rev().filter(|e| all || e.own);
        seen()
            .find(|e| name.parse() == Ok(e.id))
            .or_else(|| seen().find(|e| e.title == name))
            .or_else(|| self.find(name, all).pop())
    }
}

/// How long ago an entry was made.
pub fn age(id: u64) -> String {
    let seconds = now().saturating_sub(id) / 1_000_000;
    match seconds {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} days ago", seconds / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn dir() -> Dir {
        Dir(std::env::temp_dir().join(format!("ade-test-{}", crate::random_hex(8))))
    }
    fn add(h: &mut History, title: &str, body: &str) -> u64 {
        let part = Part {
            name: title.into(),
            kind: Kind::Text,
            mime: String::new(),
            len: body.len(),
        };
        h.add(title, false, vec![part], body.into())
    }

    #[test]
    fn earlier_sessions_are_kept_apart() {
        let dir = dir();
        let mut first = History::open(&dir.0, Path::new("/a"));
        let old = add(&mut first, "Plan.md", "old");
        let mut second = History::open(&dir.0, Path::new("/a"));
        assert!(second.pick("plan", false).is_none());
        assert_eq!(second.pick("plan", true).unwrap().id, old);
        let new = add(&mut second, "plan two.md", "new");
        assert_eq!(second.pick("PLAN", true).unwrap().id, new);
        assert_eq!(second.pick("Plan.md", true).unwrap().id, old);
        assert_eq!(second.pick(&old.to_string(), true).unwrap().id, old);
        assert!(second.pick(&old.to_string(), false).is_none());
        assert_eq!(second.find("two plan", false).len(), 1);
        assert_eq!(second.body(old).unwrap(), b"old");
        assert!(History::open(&dir.0, Path::new("/b")).entries().is_empty());
        first.refresh();
        assert_eq!(first.entries().len(), 2);
        second.remove(old);
        first.refresh();
        assert!(first.get(old).is_none());
    }

    #[test]
    fn it_is_private_and_skips_broken_entries() {
        let dir = dir();
        let mut h = History::open(&dir.0, Path::new("/a"));
        let id = add(&mut h, "a", "text");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&h.dir), mode(&h.path(id))), (0o700, 0o600));
        let data = std::fs::read(h.path(id)).unwrap();
        std::fs::write(h.path(5), &data[..data.len() - 1]).unwrap();
        std::fs::write(h.path(6), "junk").unwrap();
        assert_eq!(History::open(&dir.0, Path::new("/a")).entries().len(), 1);
    }

    #[test]
    fn it_has_a_limit_and_works_without_a_disk() {
        let mut h = History::open(Path::new("/proc/no"), Path::new("/a"));
        for n in 0..ENTRIES + 3 {
            add(&mut h, &n.to_string(), "x");
        }
        assert_eq!(h.entries().len(), ENTRIES);
        assert_eq!(h.entries()[0].title, "3");
        assert_eq!(h.body(h.entries()[0].id).unwrap(), b"x");
    }

    #[test]
    fn data_does_not_push_out_the_rest() {
        // Without a disk, so that nothing large is written.
        let mut h = History::open(Path::new("/proc/no"), Path::new("/a"));
        add(&mut h, "note", "x");
        for n in 0..10 {
            let part = |name: &str, kind, len| Part {
                name: name.into(),
                kind,
                mime: String::new(),
                len,
            };
            let parts = vec![
                part("p.html", Kind::Html, 0),
                part("x", Kind::Data, 30 << 20),
            ];
            h.add(&n.to_string(), false, parts, vec![0; 30 << 20]);
        }
        let titles: Vec<_> = h.entries().iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["note", "4", "5", "6", "7", "8", "9"]);
    }
}
