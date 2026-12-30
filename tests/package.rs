//! What a release consists of: the definition for the OpenSeat Studio, the
//! lines of the README that install it, and what `./package` refuses.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use toml::Table;

const PROGRAM: &str = env!("CARGO_BIN_EXE_openseat-ade");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const FILE: &str = "openseat-ade-x86_64-linux.tar.gz";

/// A folder of its own for each test, which goes away with it.
struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Place {
        let path = std::env::temp_dir().join(format!("ade-package-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Place(path)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    /// A program that stands in for another one: `bin` comes first on the path.
    /// `install` writes it, because a file that this process has open for writing
    /// cannot be started while another test starts something.
    fn program(&self, name: &str, text: &str) {
        let made = Command::new("install")
            .arg("-Dm755")
            .arg(self.write(&format!("{name}.sh"), text))
            .arg(self.0.join("bin").join(name))
            .status();
        assert!(made.unwrap().success());
    }

    fn path(&self) -> String {
        format!(
            "{}/bin:{}",
            self.0.display(),
            std::env::var("PATH").unwrap()
        )
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn definition() -> Table {
    let text = std::fs::read_to_string(Path::new(ROOT).join("studio/openseat-ade.toml")).unwrap();
    text.parse().unwrap()
}

/// A command of the definition, for the program that was just built.
fn command(words: &toml::Value) -> Command {
    let words: Vec<&str> = words
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap())
        .collect();
    assert_eq!(words[0], "/usr/local/bin/openseat-ade");
    let mut command = Command::new(PROGRAM);
    command.args(&words[1..]);
    command
}

#[test]
fn the_definition_has_this_version() {
    let definition = definition();
    let (minor, _) = VERSION.rsplit_once('.').unwrap();
    assert_eq!(definition["version"]["pinned"].as_str(), Some(VERSION));
    assert_eq!(
        definition["version"]["range"].as_str(),
        Some(&*format!("{minor}.x"))
    );
    for name in ["presence", "version"] {
        let out = command(&definition["install"][name]).output().unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8(out.stdout).unwrap().contains(VERSION));
    }
}

#[test]
fn the_definition_starts_us() {
    let place = Place::new("starts");
    let socket = place.0.join("ade.sock");
    place.write(
        ".config/openseat-ade/config.toml",
        "[agent.cat]\ncommand = [\"cat\"]\n",
    );
    let words: Vec<toml::Value> = definition()["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|word| {
            let word = word.as_str().unwrap();
            word.replace("{socket}", socket.to_str().unwrap())
                .replace("{workspace}", place.0.to_str().unwrap())
                .into()
        })
        .collect();
    let mut child = command(&words.into())
        .env("HOME", &place.0)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let _ = Command::new("kill").arg(child.id().to_string()).status();
    child.wait().unwrap();
    assert_eq!(line.trim(), format!("Listening on {}", socket.display()));
}

/// Runs the lines of the README for a person. The archive and its checksum come
/// from `place`, not from the internet.
fn install(place: &Place) -> (Output, PathBuf) {
    let readme = std::fs::read_to_string(Path::new(ROOT).join("README.md")).unwrap();
    let lines = readme
        .split("```sh\n")
        .find(|block| block.contains("sha256sum"))
        .and_then(|block| block.split("```").next())
        .expect("the README says how to install it");
    place.program(
        "curl",
        "#!/bin/sh\nfor a; do case $a in https://*) cp \"$RELEASE/${a##*/}\" . || exit 22;; esac; done\n",
    );
    let out = Command::new("sh")
        .args(["-c", lines])
        .env("HOME", &place.0)
        .env("TMPDIR", &place.0)
        .env("RELEASE", &place.0)
        .env("PATH", place.path())
        .output()
        .unwrap();
    (out, place.0.join(".local/bin/openseat-ade"))
}

/// An archive as `./package` makes it, with a small program that says a word.
fn release(place: &Place, word: &str) {
    let text = format!(
        "#!/bin/sh
echo {word}
"
    );
    place.write("openseat-ade/openseat-ade", &text);
    let made = Command::new("sh")
        .args([
            "-c",
            "tar -czf $0 openseat-ade && sha256sum $0 > $0.sha256",
            FILE,
        ])
        .current_dir(&place.0)
        .status();
    assert!(made.unwrap().success());
}

#[test]
fn the_readme_installs_it() {
    let place = Place::new("installs");
    release(&place, "installed");
    let (out, program) = install(&place);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        Command::new(program).output().unwrap().stdout,
        b"installed\n"
    );
}

#[test]
fn a_changed_archive_is_refused() {
    let place = Place::new("changed");
    release(&place, "installed");
    let sum = place.0.join(format!("{FILE}.sha256"));
    let right = std::fs::read(&sum).unwrap();
    release(&place, "changed");
    std::fs::write(&sum, right).unwrap();
    let (out, program) = install(&place);
    assert!(!out.status.success());
    assert!(!program.exists());
}

/// Runs `./package` with a stand-in for `cargo` that knows one crate, in `crate`.
fn package(place: &Place, tag: &str) -> String {
    let manifest = place.write("crate/Cargo.toml", "");
    let answer = format!(
        r#"{{"packages":[{{"name":"some-crate","version":"1.2.3","license":"MIT","source":"registry","manifest_path":"{}"}}]}}"#,
        manifest.display()
    );
    place.program(
        "cargo",
        &format!("#!/bin/sh\n[ \"$1\" = metadata ] || {{ echo building >&2; exit 9; }}\necho '{answer}'\n"),
    );
    let out = Command::new(Path::new(ROOT).join("package"))
        .env("CARGO_TARGET_DIR", &place.0)
        .env("PATH", place.path())
        .env("TAG", tag)
        .output()
        .unwrap();
    assert!(!out.status.success());
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn every_part_has_its_licence() {
    let place = Place::new("licence");
    let error = package(&place, "");
    assert!(error.contains("some-crate 1.2.3"), "{error}");
    assert!(!error.contains("building"), "{error}");
    // With one, it goes on.
    place.write("crate/LICENSE-MIT", "MIT");
    let error = package(&place, "");
    assert!(error.contains("building"), "{error}");
}

#[test]
fn a_wrong_tag_stops() {
    let place = Place::new("tag");
    place.write("crate/LICENSE", "MIT");
    let error = package(&place, "v99.0.0");
    assert!(
        error.contains("v99.0.0") && error.contains(VERSION),
        "{error}"
    );
    assert!(!error.contains("building"), "{error}");
    let error = package(&place, &format!("v{VERSION}"));
    assert!(error.contains("building"), "{error}");
}

/// `./check` in a folder of its own, with one test file in the browser and
/// `node` as what runs it.
fn check(place: &Place, node: &str) -> Command {
    std::fs::copy(Path::new(ROOT).join("check"), place.0.join("check")).unwrap();
    place.write("tests/browser/some.test.js", "");
    place.program("node", node);
    let mut check = Command::new("bash");
    check
        .arg(place.0.join("check"))
        .env("PATH", place.path())
        .env("TMPDIR", &place.0)
        .env("OUT", place.0.join("out"))
        .stdout(Stdio::null());
    check
}

#[test]
fn an_interrupted_check_leaves_nothing() {
    let place = Place::new("interrupted");
    // As a session with a console at work, its program waits for a second signal.
    let node = r#"#!/bin/bash
mktemp -d "$TMPDIR/home-XXXX" >"$OUT.home"
bash -c 'trap "trap exit INT TERM" INT TERM; echo $$ >"$OUT.part"; mv "$OUT.part" "$OUT"
  for i in {1..600}; do sleep 0.1; done' &
wait
"#;
    let mut check = check(&place, node).arg("browser").spawn().unwrap();
    let program = loop {
        assert!(check.try_wait().unwrap().is_none(), "it ended too early");
        if let Ok(program) = std::fs::read_to_string(place.0.join("out")) {
            break program;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let _ = Command::new("kill").arg(check.id().to_string()).status();
    assert!(!check.wait().unwrap().success());
    let left = Command::new("kill")
        .args(["-9", program.trim()])
        .stderr(Stdio::null())
        .status();
    assert!(!left.unwrap().success(), "the program still ran");
    let home = std::fs::read_to_string(place.0.join("out.home")).unwrap();
    assert!(
        !Path::new(home.trim()).exists(),
        "its folder is still there"
    );
}

#[test]
fn the_check_tests_what_it_built() {
    let place = Place::new("built");
    place.program("cargo", "#!/bin/sh\n");
    let done = check(&place, "#!/bin/sh\necho \"$ADE\" >\"$OUT\"\n")
        .env("ADE", "/an/older/program")
        .env("CARGO_TARGET_DIR", place.0.join("other"))
        .status();
    assert!(done.unwrap().success());
    assert_eq!(
        std::fs::read_to_string(place.0.join("out")).unwrap().trim(),
        place.0.join("other/debug/openseat-ade").to_str().unwrap()
    );
}
