//! The program from outside, without a browser. See tests/browser for the page.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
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
    // Each line is there as it was, in this order. New ones may come between.
    let help = String::from_utf8(help.stdout).unwrap();
    let mut lines = help.lines();
    for line in include_str!("help.txt").lines() {
        assert!(lines.any(|l| l == line), "{line}");
    }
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

/// A place of its own for each test.
fn place(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ade-cli-{}-{name}", std::process::id()))
}

/// Starts with an agent that says nothing by itself. Gives the first line too.
fn launch(more: &[&str]) -> (Child, String) {
    let config = place(&format!("{:?}.toml", std::thread::current().id()));
    std::fs::write(&config, "[agent.cat]\ncommand = [\"cat\"]\n").unwrap();
    let mut child = Command::new(PROGRAM)
        .args(["--agent", "cat", "--config", config.to_str().unwrap(), "/"])
        .args(more)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    std::fs::remove_file(&config).unwrap();
    (child, line.trim().into())
}

fn start() -> Running {
    let (child, line) = launch(&[]);
    let (address, key) = line.split_once("/#").unwrap();
    let address = address.strip_prefix("Open http://").unwrap().to_string();
    Running {
        child,
        address,
        key: key.into(),
    }
}

struct OnSocket {
    child: Child,
    path: PathBuf,
}

impl Drop for OnSocket {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .arg(self.child.id().to_string())
            .status();
        let _ = self.child.wait();
    }
}

fn start_socket(name: &str) -> OnSocket {
    let path = place(name);
    let (child, line) = launch(&["--socket", path.to_str().unwrap()]);
    let ade = OnSocket { child, path };
    assert_eq!(line, format!("Listening on {}", ade.path.display()));
    ade
}

impl OnSocket {
    fn get(&self, path: &str, headers: &str) -> String {
        let stream = UnixStream::connect(&self.path).unwrap();
        stream.set_read_timeout(PATIENCE).unwrap();
        ask(stream, path, headers)
    }
}

fn get(address: &str, path: &str, headers: &str) -> String {
    let stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(PATIENCE).unwrap();
    ask(stream, path, headers)
}

/// Gives the whole answer if the connection closes after it, else its head.
fn ask(mut stream: impl Read + Write, path: &str, headers: &str) -> String {
    write!(stream, "GET {path} HTTP/1.1\r\n{headers}\r\n").unwrap();
    let closes = headers.contains("Connection: close");
    let mut out = vec![];
    let mut buffer = [0; 4096];
    while closes || !out.ends_with(b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend(&buffer[..n]),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A message as a page sends it. The mask is zero, so the text stays as it is.
fn text(message: &str) -> Vec<u8> {
    let length = u8::try_from(message.len()).unwrap();
    assert!(length < 126);
    [&[0x81, 0x80 | length, 0, 0, 0, 0], message.as_bytes()].concat()
}

/// Opens a WebSocket and sends this. Gives what comes until `enough` says so,
/// or until the program hangs up, and whether it did.
fn talk(
    mut stream: impl Read + Write,
    headers: &str,
    messages: &[&str],
    enough: impl Fn(&str) -> bool,
) -> (String, bool) {
    write!(stream, "GET /ws HTTP/1.1\r\n{headers}{UPGRADE}\r\n").unwrap();
    for message in messages {
        stream.write_all(&text(message)).unwrap();
    }
    let mut out = vec![];
    let mut buffer = [0; 4096];
    loop {
        let seen = String::from_utf8_lossy(&out).into_owned();
        if enough(&seen) {
            return (seen, false);
        }
        match stream.read(&mut buffer) {
            Ok(0) => return (seen, true),
            Ok(n) => out.extend(&buffer[..n]),
            // What was not read by the other side ends it in this way.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => return (seen, true),
            Err(e) => panic!("{e}: {seen}"),
        }
    }
}

const UPGRADE: &str = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
    Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";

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
        let headers = format!("{host}Origin: {origin}\r\n{UPGRADE}");
        get(&ade.address, "/ws", &headers)
    };
    assert!(upgrade("https://evil.example").contains(" 403 "));
    assert!(upgrade(&format!("http://{}", ade.address)).contains(" 101 "));
}

#[test]
fn near_names_are_refused_too() {
    let ade = start();
    let port = ade.address.split_once(':').unwrap().1;
    for host in [
        String::new(),
        format!("Host: localhost:{port}\r\n"),
        "Host: 127.0.0.1\r\n".into(),
        "Host: 127.0.0.1:1\r\n".into(),
    ] {
        let answer = get(&ade.address, "/", &format!("Connection: close\r\n{host}"));
        assert!(answer.starts_with("HTTP/1.1 403"), "{host}: {answer}");
    }
    for origin in [
        String::new(),
        "Origin: null\r\n".into(),
        format!("Origin: https://{}\r\n", ade.address),
        format!("Origin: http://localhost:{port}\r\n"),
        "Origin: http://127.0.0.1:1\r\n".into(),
    ] {
        let headers = format!("Host: {}\r\n{origin}{UPGRADE}", ade.address);
        let answer = get(&ade.address, "/ws", &headers);
        assert!(answer.starts_with("HTTP/1.1 403"), "{origin}: {answer}");
    }
}

/// The agent starts when a page has told its size.
const SIZE: &str = r#"{"t":"resize","rows":24,"cols":80}"#;
const PATIENCE: Option<Duration> = Some(Duration::from_secs(30));

#[test]
fn nothing_is_heard_before_the_key() {
    let ade = start();
    let headers = format!("Host: {0}\r\nOrigin: http://{0}\r\n", ade.address);
    let open = || {
        let stream = TcpStream::connect(&ade.address).unwrap();
        stream.set_read_timeout(PATIENCE).unwrap();
        stream
    };
    let key = |key: &str| format!("{{\"t\":\"key\",\"key\":\"{key}\"}}");
    let input = |word: &str| format!("{{\"t\":\"input\",\"d\":\"{word}\\r\"}}");
    let started = |seen: &str| seen.contains("\"running\"");
    talk(open(), &headers, &[&key(&ade.key), SIZE], started);
    let wrong = "0".repeat(ade.key.len());
    for first in [
        vec![input("early")],
        vec![key(&wrong), input("early")],
        vec![key(""), input("early")],
        // Silence: it ends after five seconds.
        vec![],
    ] {
        let begun = std::time::Instant::now();
        let first: Vec<&str> = first.iter().map(String::as_str).collect();
        let (seen, closed) = talk(open(), &headers, &first, |_| false);
        assert!(closed && !seen.contains("session"), "{first:?}: {seen}");
        assert_eq!(first.is_empty(), begun.elapsed().as_secs() >= 4);
        // Only a wrong key is refused. A slow page may try again.
        assert_eq!(first.is_empty(), !seen.contains("refused"), "{first:?}");
    }
    // The agent says again what it hears. It has heard only this.
    let (seen, _) = talk(open(), &headers, &[&key(&ade.key), &input("late")], |s| {
        s.contains("late")
    });
    assert!(!seen.contains("early"), "{seen}");
}

#[test]
fn a_socket_takes_any_key_but_wants_one() {
    let ade = start_socket("key");
    let headers = "Host: s.example\r\nOrigin: https://s.example\r\n";
    let open = || {
        let stream = UnixStream::connect(&ade.path).unwrap();
        stream.set_read_timeout(PATIENCE).unwrap();
        stream
    };
    let key = r#"{"t":"key","key":"whatever"}"#;
    let started = |seen: &str| seen.contains("\"running\"");
    talk(open(), headers, &[key, SIZE], started);
    let input = r#"{"t":"input","d":"early\r"}"#;
    let (seen, closed) = talk(open(), headers, &[input], |_| false);
    assert!(closed && !seen.contains("session"), "{seen}");
    let input = r#"{"t":"input","d":"late\r"}"#;
    let (seen, _) = talk(open(), headers, &[key, input], |s| s.contains("late"));
    assert!(!seen.contains("early"), "{seen}");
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

#[test]
fn a_socket_is_private_and_goes_away() {
    let mut ade = start_socket("private");
    let mode = std::fs::metadata(&ade.path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // No port is open beside it.
    let sockets: Vec<String> = std::fs::read_dir(format!("/proc/{}/fd", ade.child.id()))
        .unwrap()
        .flatten()
        .filter_map(|f| std::fs::read_link(f.path()).ok())
        .filter_map(|l| {
            let ino = l.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?;
            Some(ino.to_string())
        })
        .collect();
    assert!(!sockets.is_empty());
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        for line in std::fs::read_to_string(table).unwrap_or_default().lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let listens = fields.get(3) == Some(&"0A");
            assert!(!(listens && sockets.iter().any(|s| Some(&s.as_str()) == fields.get(9))));
        }
    }

    let id = ade.child.id().to_string();
    assert!(Command::new("kill").arg(&id).status().unwrap().success());
    assert!(ade.child.wait().unwrap().success());
    assert!(!ade.path.exists());
}

/// Tries to listen where that is not possible, and gives the error.
fn refused(path: &str) -> String {
    let config = place(&format!("{:?}-refused.toml", std::thread::current().id()));
    std::fs::write(&config, "[agent.cat]\ncommand = [\"cat\"]\n").unwrap();
    let out = run(&["--config", config.to_str().unwrap(), "--socket", path]);
    std::fs::remove_file(&config).unwrap();
    let error = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1), "{error}");
    assert_eq!(error.lines().count(), 1, "{error}");
    assert!(error.contains(path), "{error}");
    error
}

#[test]
fn a_socket_that_is_there_is_left_alone() {
    let path = place("there");
    std::fs::write(&path, "mine").unwrap();
    let error = refused(path.to_str().unwrap());
    assert!(error.contains("there is a file already"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn a_socket_that_cannot_be_made_is_named() {
    let error = refused("/no/such/x.sock");
    assert!(error.contains("its folder does not exist"), "{error}");
    let error = refused(&format!("/tmp/{}", "x".repeat(200)));
    assert!(error.contains("too long"), "{error}");
}

#[test]
fn on_a_socket_the_origin_fits_the_host() {
    let ade = start_socket("origin");
    let page = ade.get("/", "Connection: close\r\nHost: any.example\r\n");
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    for (host, origin, status) in [
        ("s.example", Some("https://s.example"), " 101 "),
        ("s.example:8443", Some("https://s.example:8443"), " 101 "),
        ("s.example", Some("http://s.example"), " 403 "),
        ("s.example", Some("https://evil.example"), " 403 "),
        ("s.example:8443", Some("https://s.example"), " 403 "),
        ("s.example", None, " 403 "),
    ] {
        let origin = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
        let answer = ade.get("/ws", &format!("Host: {host}\r\n{origin}{UPGRADE}"));
        assert!(answer.contains(status), "{host} {origin}: {answer}");
    }
}

#[test]
fn only_the_socket_tells_whether_it_is_busy() {
    let ade = start_socket("busy");
    let answer = ade.get("/busy", "Connection: close\r\nHost: s.example\r\n");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("content-type: application/json\r\n"));
    assert!(answer.ends_with("\r\n\r\n[]"), "{answer}");

    let ade = start();
    let headers = format!("Connection: close\r\nHost: {}\r\n", ade.address);
    assert!(get(&ade.address, "/busy", &headers).starts_with("HTTP/1.1 404"));
}
