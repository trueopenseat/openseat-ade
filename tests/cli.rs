//! The program from outside, without a browser. See tests/browser for the page.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

const PROGRAM: &str = env!("CARGO_BIN_EXE_openseat-ade");

fn run(args: &[&str]) -> Output {
    Command::new(PROGRAM).args(args).output().unwrap()
}

#[test]
fn version_names_the_program() {
    let out = run(&["--version"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        concat!("openseat-ade ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn wrong_use_is_named() {
    for (args, word) in [
        (["--fast", "x"], "--fast"),
        (["--config", "/no/such.toml"], "/no/such.toml"),
        (["--port", "x"], "not a port"),
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains(word));
    }
}

#[test]
fn ade_has_help_and_says_when_nobody_answers() {
    let help = run(&["client", "/tmp/no-such-ade", "help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("ade show FILE"));
    assert_eq!(
        run(&["client", "/tmp/no-such-ade", "look"]).status.code(),
        Some(3)
    );
    assert_eq!(
        run(&["client", "/tmp/no-such-ade", "sing"]).status.code(),
        Some(2)
    );
}

struct Running {
    child: Child,
    address: String,
    key: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        // Not `kill`, so that it removes its folder.
        let _ = Command::new("kill")
            .arg(self.child.id().to_string())
            .status();
        let _ = self.child.wait();
    }
}

fn start() -> Running {
    let config =
        std::env::temp_dir().join(format!("ade-cli-{:?}.toml", std::thread::current().id()));
    std::fs::write(&config, "[agent.cat]\ncommand = [\"cat\"]\n").unwrap();
    let mut child = Command::new(PROGRAM)
        .args(["--agent", "cat", "--config", config.to_str().unwrap(), "/"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    std::fs::remove_file(&config).unwrap();
    let (address, key) = line.trim().split_once("/#").unwrap();
    let address = address.strip_prefix("Open http://").unwrap().to_string();
    Running {
        child,
        address,
        key: key.into(),
    }
}

fn get(address: &str, path: &str, headers: &str) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\n{headers}\r\n").unwrap();
    let mut out = vec![];
    let _ = stream.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn foreign_names_and_pages_are_refused() {
    let ade = start();
    let host = format!("Host: {}\r\n", ade.address);
    let own = format!("Connection: close\r\n{host}");
    let page = get(&ade.address, "/", &own);
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("frame-ancestors 'none'") && !page.contains(&ade.key));
    assert!(
        get(
            &ade.address,
            "/",
            "Connection: close\r\nHost: evil.example\r\n"
        )
        .starts_with("HTTP/1.1 403")
    );

    let upgrade = |origin: &str| {
        let headers = format!(
            "{host}Connection: Upgrade\r\nOrigin: {origin}\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
        );
        get(&ade.address, "/ws", &headers)
    };
    assert!(upgrade("https://evil.example").contains(" 403 "));
    assert!(upgrade(&format!("http://{}", ade.address)).contains(" 101 "));
}

#[test]
fn it_ends_on_a_signal_and_cleans_up() {
    let mut ade = start();
    // Its own folder in /tmp holds the full path of the program and of itself.
    let folder = || {
        std::fs::read_dir("/tmp").unwrap().flatten().find(|d| {
            let watch = format!("/proc/{}/fdinfo", ade.child.id());
            let ino = std::os::unix::fs::DirEntryExt::ino(d);
            d.file_name().to_string_lossy().starts_with("ade-")
                && std::fs::read_dir(&watch).is_ok_and(|fds| {
                    fds.flatten().any(|f| {
                        std::fs::read_to_string(f.path())
                            .is_ok_and(|t| t.contains(&format!(" ino:{ino:x} ")))
                    })
                })
        })
    };
    let mut found = None;
    for _ in 0..50 {
        found = folder().map(|d| d.path());
        if found.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let found = found.expect("the folder of the session");
    assert!(found.join("ade").is_file());
    let id = ade.child.id().to_string();
    assert!(Command::new("kill").arg(&id).status().unwrap().success());
    assert!(ade.child.wait().unwrap().success());
    assert!(!found.exists());
}
