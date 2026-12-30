//! The configuration file, and what is remembered for each folder.

use crate::core::private;
use crate::modules::{BrowserSettings, ConsoleSettings};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// One command-line agent. Only `command` is needed.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub command: Vec<String>,
    /// Arguments that hand over the introduction; `{intro}` stands for its text.
    #[serde(default)]
    pub intro: Vec<String>,
    /// Arguments that continue the last conversation.
    #[serde(default)]
    pub resume: Vec<String>,
    /// It has no terminal, but a protocol for conversations.
    pub chat: Option<Protocol>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    /// The Agent Client Protocol over standard input and output.
    Acp,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    agent: BTreeMap<String, Agent>,
    #[serde(default)]
    console: ConsoleSettings,
    #[serde(default)]
    browser: BrowserSettings,
}

pub type Agents = BTreeMap<String, Agent>;

#[derive(Debug, Default)]
pub struct Config {
    pub agents: Agents,
    pub console: ConsoleSettings,
    pub browser: BrowserSettings,
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn built_in() -> Agents {
    let plain = |command: &str| Agent {
        command: words(&[command]),
        intro: vec![],
        resume: vec![],
        chat: None,
    };
    BTreeMap::from([
        (
            "claude".into(),
            Agent {
                command: words(&["claude"]),
                intro: words(&["--append-system-prompt", "{intro}"]),
                resume: words(&["--continue"]),
                chat: None,
            },
        ),
        ("codex".into(), plain("codex")),
        ("gemini".into(), plain("gemini")),
        ("opencode".into(), plain("opencode")),
    ])
}

/// Reads the configuration. Built-in agents are left out when they are not installed;
/// the person's own always stay, so that a mistake in them shows.
pub fn read(file: Option<&Path>) -> Result<Config, String> {
    let (path, named) = match file {
        Some(path) => (path.to_path_buf(), true),
        None => (
            base("XDG_CONFIG_HOME", ".config").join("config.toml"),
            false,
        ),
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !named => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let own = parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut all = built_in();
    all.retain(|_, agent| installed(&agent.command[0]));
    all.extend(own.agents);
    Ok(Config {
        agents: all,
        console: own.console,
        browser: own.browser,
    })
}

fn parse(text: &str) -> Result<Config, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    for (name, agent) in &file.agent {
        if agent.command.first().is_none_or(|c| c.is_empty()) {
            return Err(format!("agent.{name}: command is empty"));
        }
        // The protocol has its own ways for both.
        if agent.chat.is_some() && !(agent.intro.is_empty() && agent.resume.is_empty()) {
            return Err(format!(
                "agent.{name}: intro and resume do not go together with chat"
            ));
        }
    }
    // A module checks its own table.
    file.console.check()?;
    file.browser.check()?;
    Ok(Config {
        agents: file.agent,
        console: file.console,
        browser: file.browser,
    })
}

/// Whether a command can be started, looked up as a shell would.
pub fn installed(command: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let runs = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if command.contains('/') {
        return runs(Path::new(command));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| runs(&dir.join(command)))
}

fn base(variable: &str, below_home: &str) -> PathBuf {
    let base = std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(below_home)
        });
    base.join("openseat-ade")
}

fn folders_file() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state").join("folders.toml")
}

pub fn history_dir() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state").join("history")
}

fn folders(file: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

/// The agent chosen for this folder the last time.
pub fn remembered(folder: &Path) -> Option<String> {
    folders(&folders_file()).remove(folder.to_str()?)
}

pub fn remember(folder: &Path, agent: &str) -> io::Result<()> {
    remember_in(&folders_file(), folder, agent)
}

fn remember_in(file: &Path, folder: &Path, agent: &str) -> io::Result<()> {
    let Some(folder) = folder.to_str() else {
        return Ok(());
    };
    let mut all = folders(file);
    all.insert(folder.into(), agent.into());
    save(file, &all)
}

fn save(file: &Path, all: &impl Serialize) -> io::Result<()> {
    std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))?;
    let next = file.with_extension(format!("{}.tmp", std::process::id()));
    let text = toml::to_string(all).map_err(io::Error::other)?;
    private(&next, text.as_bytes())?;
    std::fs::rename(next, file)
}

/// What is remembered of the agents with a chat in one folder.
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Chats {
    /// The person said that such an agent may start here.
    #[serde(default)]
    pub trusted: bool,
    /// The last conversation with each agent that can continue one.
    #[serde(default)]
    pub last: BTreeMap<String, String>,
}

fn chats_file() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state").join("chats.toml")
}

fn all_chats(file: &Path) -> BTreeMap<String, Chats> {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn chats(folder: &Path) -> Chats {
    let folder = folder.to_str();
    folder
        .and_then(|f| all_chats(&chats_file()).remove(f))
        .unwrap_or_default()
}

pub fn change_chats(folder: &Path, change: impl FnOnce(&mut Chats)) -> io::Result<()> {
    change_chats_in(&chats_file(), folder, change)
}

fn change_chats_in(file: &Path, folder: &Path, change: impl FnOnce(&mut Chats)) -> io::Result<()> {
    let Some(folder) = folder.to_str() else {
        return Ok(());
    };
    let mut all = all_chats(file);
    change(all.entry(folder.into()).or_default());
    save(file, &all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_enough() {
        let own = parse("[agent.mine]\ncommand = [\"mine\", \"-x\"]")
            .unwrap()
            .agents;
        assert_eq!(own["mine"].command, ["mine", "-x"]);
        assert!(own["mine"].intro.is_empty());
    }

    #[test]
    fn mistakes_name_their_place() {
        let unknown = parse("[agent.mine]\ncommand = [\"mine\"]\nintro_text = \"x\"").unwrap_err();
        assert!(unknown.contains("intro_text"), "{unknown}");
        let empty = parse("[agent.mine]\ncommand = []").unwrap_err();
        assert!(empty.contains("agent.mine"), "{empty}");
        let none = parse("[console.cobol]\ncommand = [\"x\"]").unwrap_err();
        assert!(none.contains("cobol"), "{none}");
        let browser = parse("[browser]\ncommand = []").unwrap_err();
        assert!(browser.contains("browser"), "{browser}");
    }

    #[test]
    fn a_chat_needs_its_key() {
        let agent = |more: &str| parse(&format!("[agent.a]\ncommand = [\"a\"]\n{more}"));
        assert_eq!(agent("").unwrap().agents["a"].chat, None);
        let chat = agent("chat = \"acp\"").unwrap();
        assert_eq!(chat.agents["a"].chat, Some(Protocol::Acp));
        assert!(agent("chat = \"x\"").unwrap_err().contains("acp"));
        for other in ["intro = [\"{intro}\"]", "resume = [\"-c\"]"] {
            let why = agent(&format!("chat = \"acp\"\n{other}")).unwrap_err();
            assert!(why.contains("agent.a"), "{why}");
        }
    }

    #[test]
    fn chats_are_remembered_in_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ade-test-{}", crate::random_hex(8)));
        let file = dir.join("state/chats.toml");
        change_chats_in(&file, Path::new("/a.b"), |c| c.trusted = true).unwrap();
        change_chats_in(&file, Path::new("/a.b"), |c| {
            c.last.insert("one".into(), "id".into());
        })
        .unwrap();
        change_chats_in(&file, Path::new("/c"), |_| {}).unwrap();
        let all = all_chats(&file);
        assert!(all["/a.b"].trusted && !all["/c"].trusted);
        assert_eq!(all["/a.b"].last["one"], "id");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folders_are_remembered() {
        let dir = std::env::temp_dir().join(format!("ade-test-{}", crate::random_hex(8)));
        let file = dir.join("state/folders.toml");
        remember_in(&file, Path::new("/a \"b\""), "one").unwrap();
        remember_in(&file, Path::new("/c"), "two").unwrap();
        remember_in(&file, Path::new("/c"), "three").unwrap();
        let all = folders(&file);
        assert_eq!(all["/a \"b\""], "one");
        assert_eq!(all["/c"], "three");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
