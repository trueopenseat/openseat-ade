//! OpenSeat ADE: a coding agent and its panel in the browser.

mod app;
mod client;
mod config;
mod core;
mod history;
mod lock;
mod mailbox;
mod module;
mod modules;
mod pipe;
mod server;
mod term;
mod text;
mod wire;

use rustix::fs::Mode;
use rustix::process::umask;
use std::fmt::Write;
use std::io::ErrorKind;
use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use tokio::net::{TcpListener, UnixListener};
use tokio::signal::unix::{Signal, SignalKind, signal};

const PORT: u16 = 8495;

const USAGE: &str = "\
openseat-ade: a coding agent and its panel in the browser

  openseat-ade [FOLDER] [--agent NAME] [--port N | --socket PATH] [--config FILE]

FOLDER is where the agent works; the current one if it is left out.
Without --agent, the page asks once for each folder. Ctrl-C ends it.
--socket is for the OpenSeat Studio: a Unix socket, and no key.
";

#[derive(Debug, Default, PartialEq)]
struct Options {
    folder: Option<PathBuf>,
    agent: Option<String>,
    port: Option<u16>,
    socket: Option<PathBuf>,
    config: Option<PathBuf>,
}

pub fn random_hex(bytes: usize) -> String {
    let mut data = vec![0; bytes];
    getrandom::fill(&mut data).expect("the system gives random bytes");
    data.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().cloned().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--agent" => options.agent = Some(value()?),
            "--config" => options.config = Some(value()?.into()),
            "--socket" => options.socket = Some(value()?.into()),
            "--port" => {
                let text = value()?;
                let port = text.parse().ok().filter(|p| *p != 0);
                options.port = Some(port.ok_or(format!("{text} is not a port"))?);
            }
            other if other.starts_with('-') => return Err(format!("there is no option {other}")),
            folder if options.folder.is_none() => options.folder = Some(folder.into()),
            _ => return Err("only one folder is possible".into()),
        }
    }
    if options.port.is_some() && options.socket.is_some() {
        return Err("--port and --socket do not go together".into());
    }
    Ok(options)
}

fn main() -> ExitCode {
    let mut args = Vec::new();
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(arg) => args.push(arg),
            Err(arg) => return fail(&format!("{} is not UTF-8", arg.to_string_lossy())),
        }
    }
    match args.first().map(String::as_str) {
        Some("client") if args.len() > 1 => {
            return ExitCode::from(client::run(args[1].as_ref(), &args[2..]));
        }
        Some("--help" | "-h") => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some("--version") => {
            println!("openseat-ade {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let result = options(&args).and_then(|options| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?
            .block_on(serve(options))
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => fail(&why),
    }
}

fn fail(why: &str) -> ExitCode {
    eprintln!("openseat-ade: {why}");
    ExitCode::FAILURE
}

async fn listen(port: Option<u16>) -> Result<TcpListener, String> {
    let on = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port));
    match port {
        Some(port) => on(port).await.map_err(|e| format!("port {port}: {e}")),
        None => match on(PORT).await {
            Ok(listener) => Ok(listener),
            Err(_) => on(0).await.map_err(|e| e.to_string()),
        },
    }
}

/// A socket in the file system, which goes away with the program.
struct SocketFile(PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Listens where only the same account can connect. What is there already is
/// left alone.
fn listen_on(path: &Path) -> Result<(UnixListener, SocketFile), String> {
    let text = |e: std::io::Error| {
        let why = match e.kind() {
            ErrorKind::AddrInUse => {
                "there is a file already. If no openseat-ade uses it, delete it.".into()
            }
            ErrorKind::NotFound => "its folder does not exist.".into(),
            // The library finds this one out by itself, without the system.
            ErrorKind::InvalidInput => "this path is too long for a socket.".into(),
            _ => e.to_string(),
        };
        format!("{}: {why}", path.display())
    };
    // Closed from the first moment on. Without x, folders that are made
    // meanwhile could not be used, so the rest follows below.
    let mask = umask(Mode::from_raw_mode(0o077));
    let listener = UnixListener::bind(path);
    umask(mask);
    let listener = listener.map_err(text)?;
    let file = SocketFile(path.into());
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(text)?;
    Ok((listener, file))
}

enum Listener {
    Port(TcpListener),
    Socket(UnixListener),
}

async fn serve(options: Options) -> Result<(), String> {
    let folder = options.folder.unwrap_or_else(|| ".".into());
    let folder = std::fs::canonicalize(&folder)
        .ok()
        .filter(|f| f.is_dir())
        .ok_or(format!("{} is not a folder", folder.display()))?;
    let config = config::read(options.config.as_deref())?;
    let agents = &config.agents;
    if agents.is_empty() {
        return Err(
            "no agent was found. Install one, or name its command in the configuration.".into(),
        );
    }
    let agent = match options.agent {
        Some(name) if !agents.contains_key(&name) => {
            let known: Vec<&str> = agents.keys().map(String::as_str).collect();
            return Err(format!(
                "there is no agent {name}. Found: {}",
                known.join(", ")
            ));
        }
        Some(name) => Some(name),
        None => config::remembered(&folder).filter(|name| agents.contains_key(name)),
    };

    let mut signals = Vec::new();
    for kind in [
        SignalKind::interrupt(),
        SignalKind::terminate(),
        SignalKind::hangup(),
    ] {
        signals.push((kind, signal(kind).map_err(|e| e.to_string())?));
    }
    let (listener, file) = match &options.socket {
        Some(path) => {
            let (listener, file) = listen_on(path)?;
            (Listener::Socket(listener), Some(file))
        }
        None => (Listener::Port(listen(options.port).await?), None),
    };
    let mailbox =
        mailbox::Mailbox::create().map_err(|e| format!("cannot make a folder in /tmp: {e}"))?;
    let setup = core::Setup {
        folder,
        command: mailbox.command(),
        config,
    };
    let modules = modules::MODULES.to_vec();
    let app = app::App::new(setup, agent, &config::history_dir(), modules);
    let entry = match &listener {
        Listener::Port(listener) => {
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            let key = random_hex(16);
            println!("Open http://127.0.0.1:{port}/#{key}");
            server::Entry::Port { port, key }
        }
        Listener::Socket(_) => {
            if let Some(file) = &file {
                println!("Listening on {}", file.0.display());
            }
            server::Entry::Socket
        }
    };
    let router = server::router(Arc::new(server::Door {
        app: app.clone(),
        entry,
    }));
    let page = async {
        match listener {
            Listener::Port(listener) => axum::serve(listener, router).await,
            Listener::Socket(listener) => axum::serve(listener, router).await,
        }
    };
    let answers = app.clone();
    let result = tokio::select! {
        r = page => r.map_err(|e| e.to_string()),
        r = mailbox.serve(move |request, body| {
            let app = answers.clone();
            async move { app.answer(request, body).await }
        }) => r.map_err(|e| e.to_string()),
        () = leave(&mut signals, &app, options.socket.is_some()) => Ok(()),
    };
    // Nobody listens any more, and the next session may want the same place
    // while the agent takes its time.
    drop(file);
    app.close().await;
    result
}

/// The first signal ends the program, unless a console is at work. On a
/// socket nobody sits at a terminal, and whoever sends SIGTERM means it.
async fn leave(signals: &mut [(SignalKind, Signal)], app: &app::App, on_socket: bool) {
    let came = any(signals).await;
    let busy = app.busy();
    if !busy.is_empty() && !(on_socket && came == SignalKind::terminate()) {
        eprintln!(
            "{} is still at work. Press Ctrl-C again to end it.",
            busy.join(" and ")
        );
        any(signals).await;
    }
}

async fn any(signals: &mut [(SignalKind, Signal)]) -> SignalKind {
    std::future::poll_fn(|cx| {
        for (kind, signal) in signals.iter_mut() {
            if signal.poll_recv(cx).is_ready() {
                return std::task::Poll::Ready(*kind);
            }
        }
        std::task::Poll::Pending
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Options, String> {
        options(
            &line
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn options_are_read() {
        let o = parse("work --agent claude --port 9000").unwrap();
        assert_eq!(o.folder, Some("work".into()));
        assert_eq!((o.agent.as_deref(), o.port), (Some("claude"), Some(9000)));
        let o = parse("work --socket /run/x.sock").unwrap();
        assert_eq!(o.socket, Some("/run/x.sock".into()));
        for bad in [
            "--socket",
            "--socket /x --port 9000",
            "--port 9000 --socket /x",
            "--port 0",
            "--port",
            "--fast",
            "a b",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_socket_is_never_open_to_others() {
        let path = std::env::temp_dir().join(format!("ade-test-{}", random_hex(8)));
        let done = std::sync::atomic::AtomicBool::new(false);
        let modes = std::thread::scope(|s| {
            let watch = s.spawn(|| {
                let mut modes = std::collections::BTreeSet::new();
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    if let Ok(meta) = std::fs::symlink_metadata(&path) {
                        modes.insert(meta.permissions().mode() & 0o077);
                    }
                }
                modes
            });
            for _ in 0..2000 {
                listen_on(&path).unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            watch.join().unwrap()
        });
        assert_eq!(modes.into_iter().collect::<Vec<_>>(), [0]);
    }

    #[tokio::test]
    async fn it_listens_on_this_machine_only() {
        for port in [None, Some(0)] {
            let address = listen(port).await.unwrap().local_addr().unwrap();
            assert!(address.ip().is_loopback());
        }
    }
}
