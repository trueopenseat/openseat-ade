//! OpenSeat ADE: a coding agent and its panel in the browser.

mod app;
mod client;
mod config;
mod console;
mod history;
mod lang;
mod mailbox;
mod server;
mod term;
mod wire;

use std::fmt::Write;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};

const PORT: u16 = 8495;

const USAGE: &str = "\
openseat-ade: a coding agent and its panel in the browser

  openseat-ade [FOLDER] [--agent NAME] [--port N] [--config FILE]

FOLDER is where the agent works; the current one if it is left out.
Without --agent, the page asks once for each folder. Ctrl-C ends it.
";

#[derive(Debug, Default, PartialEq)]
struct Options {
    folder: Option<PathBuf>,
    agent: Option<String>,
    port: Option<u16>,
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
        signals.push(signal(kind).map_err(|e| e.to_string())?);
    }
    let listener = listen(options.port).await?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let mailbox =
        mailbox::Mailbox::create().map_err(|e| format!("cannot make a folder in /tmp: {e}"))?;
    let app = app::App::new(
        folder,
        config,
        agent,
        mailbox.command(),
        &config::history_dir(),
    );
    let key = random_hex(16);
    println!("Open http://127.0.0.1:{port}/#{key}");

    let door = Arc::new(server::Door {
        app: app.clone(),
        key,
        port,
    });
    let answers = app.clone();
    let result = tokio::select! {
        r = axum::serve(listener, server::router(door)) => r.map_err(|e| e.to_string()),
        r = mailbox.serve(move |request, body| {
            let app = answers.clone();
            async move { app.answer(request, body).await }
        }) => r.map_err(|e| e.to_string()),
        () = leave(&mut signals, &app) => Ok(()),
    };
    app.close().await;
    result
}

/// The first signal ends the program, unless a console is at work.
async fn leave(signals: &mut [tokio::signal::unix::Signal], app: &app::App) {
    any(signals).await;
    let busy = app.busy();
    if !busy.is_empty() {
        eprintln!(
            "{} is still at work. Press Ctrl-C again to end it.",
            busy.join(" and ")
        );
        any(signals).await;
    }
}

async fn any(signals: &mut [tokio::signal::unix::Signal]) {
    std::future::poll_fn(|cx| {
        if signals.iter_mut().any(|s| s.poll_recv(cx).is_ready()) {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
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
        for bad in ["--port 0", "--port", "--fast", "a b"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn it_listens_on_this_machine_only() {
        for port in [None, Some(0)] {
            let address = listen(port).await.unwrap().local_addr().unwrap();
            assert!(address.ip().is_loopback());
        }
    }
}
