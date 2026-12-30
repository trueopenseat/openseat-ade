//! A browser that the person and the agent share. Not built yet.

mod read;

use crate::module::Module;
use std::net::Ipv4Addr;

pub static MODULE: Module = Module {
    name: "browse",
    script: include_str!("../../web/browse.js"),
    style: include_str!("../../web/browse.css"),
    ..Module::NONE
};

/// The address to open, or None if it is not one of the web. A page or a file
/// of this computer is opened by no other way, so this is the place to refuse.
fn address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.contains(char::is_control) {
        return None;
    }
    let start = text.to_ascii_lowercase();
    if start.starts_with("http://") || start.starts_with("https://") {
        return Some(text.into());
    }
    let host = text.split(['/', '?', '#']).next()?;
    // Before a colon stands a scheme, if no port follows.
    let name = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        Some(_) if !host.ends_with(']') => return None,
        _ => host,
    };
    let here = name == "localhost"
        || name == "[::1]"
        || name.ends_with(".localhost")
        || name
            .parse::<Ipv4Addr>()
            .is_ok_and(|a| a.is_loopback() || a.is_unspecified());
    if name.is_empty() || !here && !text.contains(['.', ':', '/']) {
        // One word is a mistaken command.
        return None;
    }
    let scheme = if here { "http" } else { "https" };
    Some(format!("{scheme}://{text}"))
}

/// Whether a page may stand at this address. Files and the browser's own
/// pages may not, whoever leads there.
fn of_the_web(url: &str) -> bool {
    let known = [
        "http://",
        "https://",
        "blob:http://",
        "blob:https://",
        "about:blank",
        // The browser's page about a failure
        "chrome-error:",
    ];
    known.iter().any(|start| url.starts_with(start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_needs_no_scheme() {
        for (text, url) in [
            ("http://a.example/x y", "http://a.example/x y"),
            ("HTTPS://a.example", "HTTPS://a.example"),
            ("a.example", "https://a.example"),
            ("a.example:8443/x?u=b:c", "https://a.example:8443/x?u=b:c"),
            ("localhost", "http://localhost"),
            ("localhost:5173/cart", "http://localhost:5173/cart"),
            ("shop.localhost:80", "http://shop.localhost:80"),
            ("127.0.0.1:80", "http://127.0.0.1:80"),
            ("[::1]:80", "http://[::1]:80"),
            ("[::1]", "http://[::1]"),
            ("127.evil.example", "https://127.evil.example"),
        ] {
            assert_eq!(address(text).as_deref(), Some(url));
        }
    }

    #[test]
    fn only_the_web_can_be_opened() {
        for text in [
            "file:///etc/passwd",
            "FILE:/etc/passwd",
            "file:\\\\etc",
            " file:///etc/passwd",
            "fi\nle:///etc/passwd",
            "view-source:http://a.example",
            "chrome://settings",
            "about:blank",
            "data:text/html,x",
            "javascript:alert(1)",
            "blob:http://a.example/1",
            "filesystem:http://a.example/x",
            "ftp://a.example",
            "http:/a.example",
            "/etc/passwd",
            "",
            "reload",
        ] {
            assert_eq!(address(text), None, "{text}");
        }
    }

    #[test]
    fn pages_cannot_lead_elsewhere() {
        for url in [
            "http://a.example/",
            "https://a.example/",
            "about:blank",
            "chrome-error://chromewebdata/",
            "blob:https://a.example/1",
        ] {
            assert!(of_the_web(url), "{url}");
        }
        for url in [
            "file:///etc/passwd",
            "chrome://settings/",
            "data:text/html,x",
            "view-source:http://a.example/",
            "blob:file:///x",
            "blob:null/1",
            "filesystem:file:///x",
        ] {
            assert!(!of_the_web(url), "{url}");
        }
    }
}
