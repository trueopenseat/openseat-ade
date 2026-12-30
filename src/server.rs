//! The page and its one connection.

use crate::app::{App, FromPage, PAGE_QUEUE};
use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc};

const PAGE_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
connect-src 'self'; img-src 'self' data:; frame-src 'self'; frame-ancestors 'none'; \
base-uri 'none'; form-action 'none'";

/// Scripts run, but without an origin of their own and without a network.
const FRAME_POLICY: &str = "sandbox allow-scripts; default-src 'none'; \
script-src 'unsafe-inline' 'wasm-unsafe-eval' blob:; worker-src blob:; \
style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; \
frame-ancestors 'self'; base-uri 'none'; form-action 'none'";

/// How a page gets in.
pub enum Entry {
    /// A port of this machine, which every account and every website that is
    /// open here can reach. So there is a key.
    Port { port: u16, key: String },
    /// A socket that only the same account can open, behind a server that has
    /// checked who comes and speaks HTTPS with the browser.
    Socket,
}

pub struct Door {
    pub app: Arc<App>,
    pub entry: Entry,
}

/// The origin that the page of this request has.
fn own_origin(entry: &Entry, headers: &HeaderMap) -> Option<Vec<u8>> {
    match entry {
        Entry::Port { port, .. } => Some(format!("http://127.0.0.1:{port}").into()),
        Entry::Socket => {
            let host = headers.get(header::HOST)?;
            Some([b"https://", host.as_bytes()].concat())
        }
    }
}

pub fn router(door: Arc<Door>) -> Router {
    let file = |kind: &'static str, text: &'static str| {
        get(async move || ([(header::CONTENT_TYPE, kind)], text))
    };
    let script = "text/javascript; charset=utf-8";
    let style = "text/css; charset=utf-8";
    let mut router = Router::new()
        .route("/", get(page))
        .route("/app.js", file(script, include_str!("../web/app.js")))
        .route("/app.css", file(style, include_str!("../web/app.css")))
        .route(
            "/xterm.js",
            file(script, include_str!("../web/vendor/xterm.js")),
        )
        .route(
            "/xterm.css",
            file(style, include_str!("../web/vendor/xterm.css")),
        )
        .route("/frame", get(frame))
        .route("/ws", get(connect));
    if let Entry::Socket = door.entry {
        router = router.route("/busy", get(busy));
    }
    router
        .layer(from_fn_with_state(door.clone(), guard))
        .with_state(door)
}

/// Refuses other host names on a port, so that no foreign name can point here.
async fn guard(State(door): State<Arc<Door>>, request: Request, next: Next) -> Response {
    let host = request.headers().get(header::HOST);
    if let Entry::Port { port, .. } = door.entry
        && host.is_none_or(|h| h.as_bytes() != format!("127.0.0.1:{port}").as_bytes())
    {
        return (
            StatusCode::FORBIDDEN,
            "Open the address that openseat-ade printed.\n",
        )
            .into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn html(policy: &'static str, body: impl IntoResponse) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CONTENT_SECURITY_POLICY, policy),
    ];
    (headers, body).into_response()
}

async fn page() -> Response {
    html(PAGE_POLICY, include_str!("../web/index.html"))
}

/// Tells the OpenSeat Studio whether to leave the session running. It reads
/// the form in which Jupyter lists its kernels.
async fn busy(State(door): State<Arc<Door>>) -> impl IntoResponse {
    let list = if door.app.at_work(Instant::now()) {
        r#"[{"execution_state":"busy"}]"#
    } else {
        "[]"
    };
    ([(header::CONTENT_TYPE, "application/json")], list)
}

/// One page that holds all drawing parts, because it may load nothing.
async fn frame() -> Response {
    static FRAME: OnceLock<Bytes> = OnceLock::new();
    let whole = FRAME.get_or_init(|| {
        let mut out = String::from("<!doctype html><meta charset=utf-8>");
        out += "<meta name=viewport content='width=device-width,initial-scale=1'>";
        for css in [
            include_str!("../web/vendor/diff2html.min.css"),
            include_str!("../web/frame.css"),
        ] {
            out += &format!("<style>{css}</style>");
        }
        out += "<main id=item></main>";
        for js in [
            include_str!("../web/vendor/marked.umd.js"),
            include_str!("../web/vendor/mermaid.min.js"),
            include_str!("../web/vendor/diff2html.min.js"),
        ] {
            out += &format!("<script>{js}</script>");
        }
        for (id, module) in [
            ("pdf", include_str!("../web/vendor/pdf.min.mjs")),
            (
                "pdf-worker",
                include_str!("../web/vendor/pdf.worker.min.mjs"),
            ),
        ] {
            out += &format!("<script type=text/plain id={id}>{module}</script>");
        }
        out += &format!("<script>{}</script>", include_str!("../web/frame.js"));
        out.into()
    });
    html(FRAME_POLICY, whole.clone())
}

async fn connect(
    State(door): State<Arc<Door>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let own = own_origin(&door.entry, &headers);
    let origin = headers.get(header::ORIGIN).map(|o| o.as_bytes());
    if own.is_none() || origin != own.as_deref() {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_message_size(16 << 20)
        .on_upgrade(move |socket| talk(door, socket))
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum First {
    Key { key: String },
}

/// Compares without telling by its duration where the difference is.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

fn fits(entry: &Entry, shown: &str) -> bool {
    match entry {
        Entry::Port { key, .. } => same(shown, key),
        Entry::Socket => true,
    }
}

async fn talk(door: Arc<Door>, socket: WebSocket) {
    let (mut to, mut from) = socket.split();
    let first = tokio::time::timeout(Duration::from_secs(5), from.next()).await;
    let open = matches!(
        first,
        Ok(Some(Ok(Message::Text(text))))
            if matches!(serde_json::from_str(&text), Ok(First::Key { key }) if fits(&door.entry, &key))
    );
    if !open {
        let _ = to
            .send(Message::Binary("{\"t\":\"refused\"}\n".into()))
            .await;
        let _ = to.close().await;
        return;
    }
    let (queue, mut waiting) = mpsc::channel::<Vec<u8>>(PAGE_QUEUE);
    let slow = Arc::new(Notify::new());
    let id = door.app.attach(queue, slow.clone());
    let write = async {
        loop {
            tokio::select! {
                message = waiting.recv() => match message {
                    Some(message) => if to.send(Message::Binary(message.into())).await.is_err() { break },
                    // Another page took over; its last message is sent.
                    None => { let _ = to.close().await; break }
                },
                () = slow.notified() => break,
            }
        }
    };
    let read = async {
        while let Some(Ok(message)) = from.next().await {
            match message {
                Message::Text(text) => {
                    if let Ok(message) = serde_json::from_str::<FromPage>(&text) {
                        door.app.hear(id, message);
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    tokio::select! { () = write => {}, () = read => {} }
    door.app.detach(id);
}

#[cfg(test)]
mod tests {
    #[test]
    fn nothing_inlined_ends_its_script_early() {
        for js in [
            include_str!("../web/vendor/marked.umd.js"),
            include_str!("../web/vendor/mermaid.min.js"),
            include_str!("../web/vendor/diff2html.min.js"),
            include_str!("../web/vendor/pdf.min.mjs"),
            include_str!("../web/vendor/pdf.worker.min.mjs"),
            include_str!("../web/frame.js"),
        ] {
            assert!(!js.to_lowercase().contains("</script"));
        }
    }
}
