//! What the agent does in the browser, and what it hears about the page.

use super::read::{Control, Text, Tree};
use super::*;
use crate::text::{one_line, short};
use std::collections::VecDeque;

/// How long a page may take to be ready.
const LOADS: Duration = Duration::from_secs(20);
/// How long a name is looked for.
const LOOKS: Duration = Duration::from_secs(25);
/// How long the parts of a page are asked for. Then what is there must do.
const READS: Duration = Duration::from_secs(15);
const STARTS: Duration = Duration::from_secs(15);
/// The agent keeps still for so long after the person did something.
const IN_USE: Duration = Duration::from_secs(2);

/// A page with at most so many elements is taken in one piece, if it moves too
/// much for several. The browser needs about a tenth of a second for it.
const SMALL: u64 = 3000;

/// All that can be a control. Which of them is one, the browser says later.
const CONTROLS: &str =
    "a, area, button, input, select, textarea, summary, option, [role], [contenteditable]";

/// Some of them, without those that surely have another name: links and buttons
/// with nothing but another text. Only letters and digits count here, because
/// the browser may write the rest in another way.
const SOME: &str = r"function (from, to, name) {
  const plain = text => text.normalize('NFKC').replace(/[^\p{L}\p{N}]/gu, '')
  // To ask each element for its labels takes very long.
  const labelled = new Set([...document.querySelectorAll('label')].map(l => l.control))
  const bare = e => /^(A|BUTTON)$/.test(e.tagName) && !e.children.length && !labelled.has(e)
    && !e.getAttributeNames().some(a => a === 'title' || a.startsWith('aria-'))
    && getComputedStyle(e).textTransform === 'none'
    && ['', '::before', '::after'].every(part => /^(none|normal)$/.test(getComputedStyle(e, part).content))
  const asked = plain(name)
  return this.slice(from, to).filter(e => plain(e.textContent) === asked || !bare(e))
}";

/// So many of them are asked for their names at once. Each question is a task
/// of its own for the page, which can do something else in between.
const NAMES: usize = 500;

/// Prepares a field for a text, or enters what cannot be typed.
pub(super) const FILL: &str = r"function (text) {
  if (this.disabled || this.readOnly) return 'fixed'
  if (this.tagName === 'SELECT') return 'list'
  this.focus()
  if (/^(date|time|month|week|datetime-local|color|range)$/.test(this.type)) {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(this, text)
    for (const t of ['input', 'change']) this.dispatchEvent(new Event(t, { bubbles: true }))
    return this.value === text ? 'done' : 'wrong'
  }
  if (this.isContentEditable) getSelection().selectAllChildren(this)
  else if (this.tagName === 'TEXTAREA' || this.tagName === 'INPUT' &&
    !/^(checkbox|radio|button|submit|reset|image|file)$/.test(this.type)) this.select()
  else return 'none'
  return 'ready'
}";

impl Browse {
    pub(super) async fn fulfil(
        self: &Arc<Self>,
        wish: Wish,
        until: Instant,
    ) -> Result<Answer, Answer> {
        if let Wish::Open { url } = &wish {
            // Whoever wrote the request, the rule holds here.
            let url = address(url).ok_or_else(|| Answer::new(2, NO_WEB))?;
            return self.open(&url, until).await;
        }
        {
            let s = self.state.lock();
            if s.browser.is_none() {
                return Err(no(s.none()));
            }
        }
        let reads = matches!(wish, Wish::Read { .. });
        if !reads {
            self.not_in_use()?;
        }
        if let Wish::Close = wish {
            let mut s = self.state.lock();
            s.trouble = None;
            self.close(&mut s);
            return Ok(Answer::new(0, "The browser is closed."));
        }
        let session = self.session()?;
        let answers = matches!(wish, Wish::Yes { .. } | Wish::No);
        let suggestion = {
            let mut s = self.state.lock();
            let browser = s.browser.as_mut().ok_or_else(|| no(CLOSED))?;
            let method = if answers { ANSWERS } else { "" };
            if let Some(why) = browser.hindered(&session, method) {
                return Err(no(why));
            }
            let question = browser.tab().and_then(|t| t.question.as_ref());
            if answers && question.is_none() {
                return Err(no("the page asks nothing."));
            }
            question.and_then(|q| q.suggestion.clone())
        };
        if matches!(wish, Wish::Yes { text: Some(_) }) && suggestion.is_none() {
            return Err(no(
                "the page does not ask for a text. Use \"ade browse yes\".",
            ));
        }
        let all = matches!(wish, Wish::Read { all: true });
        if !reads {
            self.show();
        }
        let done = match wish {
            Wish::Click { what } => {
                let control = self.find(&session, &what, until).await?;
                self.click(&session, &control, until).await
            }
            Wish::Type { what, text } => {
                let control = self.find(&session, &what, until).await?;
                self.fill(&session, &control, &text, until).await
            }
            Wish::Key { name } => self.press(&session, &name, until).await,
            Wish::Back => match self.back(until).await {
                Ok(true) => Ok(()),
                Ok(false) => Err(no("there is no page before this one.")),
                Err(answer) => Err(answer),
            },
            Wish::Yes { .. } | Wish::No => {
                let text = match &wish {
                    Wish::Yes { text: Some(text) } => text.clone(),
                    _ => suggestion.unwrap_or_default(),
                };
                let how = json!({"accept": !matches!(wish, Wish::No), "promptText": text});
                let reply = self.call(&session, ANSWERS, how, until);
                match reply.await {
                    // The person was faster.
                    Err(Failed::Refused) => Ok(()),
                    reply => or_changed(reply).map(drop),
                }
            }
            Wish::Read { .. } | Wish::Open { .. } | Wish::Close => Ok(()),
        };
        done?;
        self.report(all, until).await
    }

    async fn open(self: &Arc<Self>, url: &str, until: Instant) -> Result<Answer, Answer> {
        let command = self.core.setup.config.browser.found().ok_or_else(|| {
            no("no Chromium or Chrome was found. Ask the user to install one, or use \"ade show\".")
        })?;
        self.core.may("browse", until).await?;
        self.not_in_use()?;
        let starts_now = {
            let mut s = self.state.lock();
            let none = s.browser.is_none();
            if none {
                self.start(&mut s, &command)?;
            }
            none
        };
        let starts = until.min(Instant::now() + STARTS);
        let session = loop {
            match self.session() {
                Ok(session) => break session,
                Err(_) if self.state.lock().browser.is_none() => {
                    let s = self.state.lock();
                    if s.closed {
                        return Err(no(CLOSED));
                    }
                    let why = short(&one_line(s.trouble.as_deref().unwrap_or_default()), 500);
                    let why = why.trim_end_matches('.');
                    return Err(no(format!("the browser did not start: {why}.")));
                }
                Err(_) if Instant::now() > starts => {
                    self.close(&mut self.state.lock());
                    return Err(no("the browser did not start: it does not answer."));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        };
        if starts_now {
            // Its first page has taken all orders before this one, so that no
            // news about the way to the address is missed.
            let nothing = json!({"expression": "0"});
            or_changed(
                self.call(&session, "Runtime.evaluate", nothing, until)
                    .await,
            )?;
        }
        self.show();
        let loads = until.min(Instant::now() + LOADS);
        let reply = self.order(&session, "Page.navigate", json!({"url": url}));
        let reply = match tokio::time::timeout_at(loads, reply).await {
            Err(_) => {
                let text = "Still loading. Use \"ade browse read\" in a moment.";
                return Ok(Answer::new(0, text));
            }
            Ok(reply) => reply.unwrap_or_else(|_| Err(self.gone())),
        };
        let went = reply.map_err(|failed| match failed {
            Failed::Refused => Answer::new(2, "this is no valid address."),
            Failed::Stopped(why) => no(why),
        })?;
        let error = went["errorText"].as_str().unwrap_or_default();
        // A download ends like this too, and has a note.
        if !error.is_empty() && error != "net::ERR_ABORTED" {
            let error = error.trim_start_matches("net::");
            return Err(no(format!("the page did not open: {error}.")));
        }
        if error.is_empty()
            && let Some(tab) = self.state.lock().browser.as_mut().and_then(Browser::tab)
        {
            // The news about it may come later.
            tab.crashed = false;
        }
        self.report(false, until).await
    }

    fn not_in_use(&self) -> Result<(), Answer> {
        let used = self.state.lock().used;
        match used.is_some_and(|at| at.elapsed() < IN_USE) {
            true => Err(no("the user is using the browser. Try again in a moment.")),
            false => Ok(()),
        }
    }

    /// The page that is shown now. A command keeps to it.
    pub(super) fn session(&self) -> Result<String, Answer> {
        let mut s = self.state.lock();
        let none = s.none();
        let browser = s.browser.as_mut().ok_or_else(|| no(none))?;
        let tab = browser.tab().ok_or_else(|| no(NONE))?;
        Ok(tab.session.clone())
    }

    fn order(&self, session: &str, method: &str, params: Value) -> oneshot::Receiver<Reply> {
        let mut s = self.state.lock();
        let Some(browser) = &mut s.browser else {
            return oneshot::channel().1;
        };
        // The page stands still while it asks, and would not answer.
        if let Some(why) = browser.hindered(session, method) {
            let (tell, wait) = oneshot::channel();
            let _ = tell.send(Err(Failed::Stopped(why)));
            return wait;
        }
        browser.order(session, method, params)
    }

    pub(super) async fn call(
        &self,
        session: &str,
        method: &str,
        params: Value,
        until: Instant,
    ) -> Reply {
        let reply = self.order(session, method, params);
        self.wait(reply, until.min(Instant::now() + REACTS)).await
    }

    async fn wait(&self, reply: oneshot::Receiver<Reply>, until: Instant) -> Reply {
        match tokio::time::timeout_at(until, reply).await {
            Ok(reply) => reply.unwrap_or_else(|_| Err(self.gone())),
            Err(_) => Err(Failed::Stopped(
                "the page does not react. \"ade browse URL\" opens another one.".into(),
            )),
        }
    }

    /// Why nobody answers any more.
    fn gone(&self) -> Failed {
        Failed::Stopped(self.state.lock().none().into())
    }

    /// Runs one of the functions above on an element.
    pub(super) async fn run(
        &self,
        session: &str,
        object: &str,
        function: &str,
        arguments: Value,
        until: Instant,
    ) -> Result<Value, Answer> {
        let params = json!({"objectId": object, "functionDeclaration": function,
            "arguments": arguments, "returnByValue": true, "userGesture": true});
        let reply = self.call(session, "Runtime.callFunctionOn", params, until);
        let mut reply = or_changed(reply.await)?;
        Ok(reply["result"]["value"].take())
    }

    async fn find(&self, session: &str, what: &str, until: Instant) -> Result<Control, Answer> {
        if let Ok(number) = what.parse::<usize>() {
            let control = {
                let mut s = self.state.lock();
                let tab = s.browser.as_mut().and_then(Browser::tab);
                let tab = tab.filter(|t| t.session == session && !t.controls.is_empty());
                let controls = &tab.ok_or_else(|| no(CHANGED))?.controls;
                let found = number.checked_sub(1).and_then(|i| controls.get(i));
                found.cloned()
            };
            let control = control.ok_or_else(|| no(format!("there is no control {number}.")))?;
            // It may be another one by now, although it is in the same place.
            let which = json!({"backendNodeId": control.node, "fetchRelatives": false});
            let now = self.call(session, "Accessibility.getPartialAXTree", which, until);
            let now = or_changed(now.await)?;
            return match read::control(&now["nodes"][0]) {
                Some(now) if now == control => Ok(control),
                _ => Err(no(CHANGED)),
            };
        }
        let _one = self.reads.lock().await;
        self.switch(session, true, until).await?;
        let found = self.named(session, what, until).await;
        let names = json!({"objectGroup": "names"});
        for (method, params) in [
            ("DOM.disable", json!({})),
            ("Runtime.releaseObjectGroup", names),
        ] {
            let _ = self.call(session, method, params, until).await;
        }
        let _ = self.switch(session, false, until).await;
        found
    }

    /// The only control with this name. The browser finds at once what can be
    /// one, but it needs long for the names. So it is asked for a few at a time.
    async fn named(&self, session: &str, what: &str, until: Instant) -> Result<Control, Answer> {
        let ends = until.min(Instant::now() + LOOKS);
        let page = self.root(session, until).await?;
        let ask = async |method: &str, params| {
            or_changed(self.call(session, method, params, until).await)
        };
        ask("DOM.getDocument", json!({"depth": 0})).await?;
        let search = json!({"query": CONTROLS, "includeUserAgentShadowDOM": true});
        let search = ask("DOM.performSearch", search).await?;
        let count = search["resultCount"].as_u64().unwrap_or(0);
        let list = json!({"expression": format!("[...document.querySelectorAll('{CONTROLS}')]"),
            "objectGroup": "names"});
        let list = ask("Runtime.evaluate", list).await?["result"].take();
        // The page itself gives its elements much faster than the search does,
        // but it knows none in closed parts.
        let closed = list["description"] != format!("Array({count})");
        let mut elements = vec![];
        for from in (0..count).step_by(NAMES) {
            if Instant::now() > ends {
                return Err(no(TOO_LONG));
            }
            let to = count.min(from + NAMES as u64);
            if closed {
                let part =
                    json!({"searchId": search["searchId"], "fromIndex": from, "toIndex": to});
                let part = ask("DOM.getSearchResults", part).await?;
                let part = part["nodeIds"].as_array().into_iter().flatten();
                elements.extend(part.map(|id| json!({"nodeId": id, "fetchRelatives": false})));
            } else {
                let part = json!({"objectId": list["objectId"], "functionDeclaration": SOME,
                    "arguments": [{"value": from}, {"value": to}, {"value": what}]});
                let part = ask("Runtime.callFunctionOn", part).await?;
                let part = json!({"objectId": part["result"]["objectId"], "ownProperties": true});
                let part = ask("Runtime.getProperties", part).await?;
                let part = part["result"].as_array().into_iter().flatten();
                let part = part.map(|element| &element["value"]["objectId"]);
                let part = part.filter(|id| id.is_string());
                elements.extend(part.map(|id| json!({"objectId": id, "fetchRelatives": false})));
            }
        }
        let mut names = elements
            .into_iter()
            .map(|which| self.order(session, "Accessibility.getPartialAXTree", which));
        // So many are on their way at any time.
        let mut asked: VecDeque<_> = names.by_ref().take(NAMES).collect();
        let mut found = vec![];
        while let Some(reply) = asked.pop_front() {
            if Instant::now() > ends {
                return Err(no(TOO_LONG));
            }
            asked.extend(names.next());
            let now = match self.wait(reply, until.min(Instant::now() + REACTS)).await {
                Ok(now) => now,
                // It has gone in the meantime.
                Err(Failed::Refused) => continue,
                Err(failed) => return Err(why(failed)),
            };
            let control = read::control(&now["nodes"][0]).filter(|c| c.name == what);
            let Some(control) = control else { continue };
            let node = json!({"backendNodeId": control.node});
            let above = self.call(session, "Accessibility.getAXNodeAndAncestors", node, until);
            match above.await.map(nodes) {
                // What stands in a frame has another page above it.
                Ok(above) => {
                    let top = above.last().map(|n| &n["nodeId"]);
                    if top == Some(&page["nodeId"]) && read::is_read(&above) {
                        found.push(control);
                    }
                }
                Err(Failed::Refused) => {}
                Err(failed) => return Err(why(failed)),
            }
            if found.len() > 1 {
                return Err(no("several controls have this name. Use a number."));
            }
        }
        found.pop().ok_or_else(|| {
            no("there is no control with this name. \"ade browse read\" shows them.")
        })
    }

    /// The parts of a page can be asked for only while this is on. It slows
    /// the page down, so it is on only for a moment.
    async fn switch(&self, session: &str, on: bool, until: Instant) -> Result<(), Answer> {
        let how = if on { "enable" } else { "disable" };
        let method = format!("Accessibility.{how}");
        let reply = self.call(session, &method, json!({}), until);
        or_changed(reply.await).map(drop)
    }

    /// The page itself, without what stands in it.
    async fn root(&self, session: &str, until: Instant) -> Result<Value, Answer> {
        // The first time, a long page needs longer than others.
        let root = self.order(session, "Accessibility.getRootAXNode", json!({}));
        Ok(or_changed(self.wait(root, until).await)?["node"].take())
    }

    /// Whether the whole page can be taken in one piece. It stands still for that.
    async fn is_small(&self, session: &str, until: Instant) -> bool {
        let count = json!({"expression": "document.getElementsByTagName('*').length"});
        let count = self.call(session, "Runtime.evaluate", count, until).await;
        count.is_ok_and(|c| c["result"]["value"].as_u64().is_some_and(|n| n <= SMALL))
    }

    /// The page as far as it is told, however long it is: title, text, and
    /// whether parts of it went away meanwhile.
    async fn pieces(
        &self,
        session: &str,
        all: bool,
        until: Instant,
    ) -> Result<(String, Text, bool), Answer> {
        // Some time is left for the last look at it.
        let enough = (until - Duration::from_secs(2)).min(Instant::now() + READS);
        let mut root = self.root(session, until).await?;
        loop {
            let id = root["nodeId"].clone();
            let mut tree = Tree::new(vec![root]);
            let mut text = read::read(&tree, all);
            let mut torn = false;
            while !text.missing.is_empty() && Instant::now() < enough {
                let parts = text.missing.into_iter().map(|id| {
                    let which = json!({"id": id});
                    let part = self.order(session, "Accessibility.getChildAXNodes", which);
                    (id, part)
                });
                for (id, part) in parts.collect::<Vec<_>>() {
                    match self.wait(part, until).await {
                        Ok(part) => tree.fill(&id, nodes(part)),
                        // It has gone in the meantime.
                        Err(Failed::Refused) => {
                            torn = true;
                            tree.fill(&id, vec![]);
                        }
                        Err(failed) => return Err(why(failed)),
                    }
                }
                text = read::read(&tree, all);
            }
            if torn && self.is_small(session, until).await {
                let whole = self.call(session, "Accessibility.getFullAXTree", json!({}), until);
                if let Ok(whole) = whole.await {
                    tree = Tree::new(nodes(whole));
                    text = read::read(&tree, all);
                    torn = false;
                }
            }
            // Another page may have come while this one was read.
            root = self.root(session, until).await?;
            if root["nodeId"] == id {
                return Ok((tree.title(), text, torn));
            }
            if Instant::now() > enough {
                return Err(no(CHANGED));
            }
        }
    }

    async fn click(&self, session: &str, control: &Control, until: Instant) -> Result<(), Answer> {
        let node = json!({"backendNodeId": control.node});
        let hidden = || no("this control cannot be seen, so it cannot be clicked.");
        for method in ["DOM.scrollIntoViewIfNeeded", "DOM.getContentQuads"] {
            let reply = match self.call(session, method, node.clone(), until).await {
                Err(Failed::Refused) => return Err(hidden()),
                reply => or_changed(reply)?,
            };
            if method == "DOM.scrollIntoViewIfNeeded" {
                continue;
            }
            let quads = reply["quads"].as_array().into_iter().flatten();
            let (x, y) = quads.filter_map(middle).next().ok_or_else(hidden)?;
            for (how, clicks) in [("Moved", 0), ("Pressed", 1), ("Released", 1)] {
                let button = if clicks > 0 { "left" } else { "none" };
                let params = json!({"type": format!("mouse{how}"), "x": x, "y": y,
                    "button": button, "clickCount": clicks});
                let reply = self.call(session, "Input.dispatchMouseEvent", params, until);
                self.gone_is_fine(reply.await, session)?;
            }
        }
        Ok(())
    }

    async fn fill(
        &self,
        session: &str,
        control: &Control,
        text: &str,
        until: Instant,
    ) -> Result<(), Answer> {
        let node = json!({"backendNodeId": control.node});
        let object = self.call(session, "DOM.resolveNode", node, until).await;
        let object = or_changed(object)?;
        let object = object["object"]["objectId"].as_str().unwrap_or_default();
        let value = json!([{"value": text}]);
        let how = self.run(session, object, FILL, value, until).await?;
        match how.as_str().unwrap_or_default() {
            "ready" if text.is_empty() => self.press(session, "Backspace", until).await,
            "ready" => {
                let text = json!({"text": text});
                let reply = self.call(session, "Input.insertText", text, until);
                self.gone_is_fine(reply.await, session)
            }
            "list" => {
                let list = self.run(session, object, CHOICES, json!([]), until).await?;
                let choices = list["choices"].as_array().into_iter().flatten();
                let at = choices
                    .enumerate()
                    .position(|(i, c)| c == text && list["off"][i] != true);
                let at = at.ok_or_else(|| no("the list does not offer this."))?;
                let at = json!([{"value": at}]);
                self.run(session, object, CHOOSE, at, until).await.map(drop)
            }
            "done" => Ok(()),
            "fixed" => Err(no("this field cannot be changed.")),
            "wrong" => Err(no(
                "the field does not take this. Write a date as 2026-01-31, a time as 09:30.",
            )),
            _ => Err(no("this is no field for text. Use \"ade browse click\".")),
        }
    }

    async fn press(&self, session: &str, name: &str, until: Instant) -> Result<(), Answer> {
        for how in ["keyDown", "keyUp"] {
            let reply = self.call(session, "Input.dispatchKeyEvent", press(how, name), until);
            self.gone_is_fine(reply.await, session)?;
        }
        Ok(())
    }

    /// A page may close itself when it is clicked. Then another one is shown.
    fn gone_is_fine(&self, reply: Reply, session: &str) -> Result<(), Answer> {
        match reply {
            Err(Failed::Stopped(_)) if self.session().is_ok_and(|now| now != session) => Ok(()),
            Err(Failed::Refused) => Ok(()),
            reply => or_changed(reply).map(drop),
        }
    }

    /// The page before, or the one that has opened this one. False if there is
    /// none.
    pub(super) async fn back(&self, until: Instant) -> Result<bool, Answer> {
        let session = self.session()?;
        let past = self.call(&session, "Page.getNavigationHistory", json!({}), until);
        let past = or_changed(past.await)?;
        let now = past["currentIndex"].as_u64().unwrap_or(0) as usize;
        let entry = now.checked_sub(1).map(|i| &past["entries"][i]);
        let entry = entry.filter(|e| e["url"] != "about:blank");
        if let Some(entry) = entry {
            let entry = json!({"entryId": entry["id"]});
            let reply = self.call(&session, "Page.navigateToHistoryEntry", entry, until);
            return or_changed(reply.await).map(|_| true);
        }
        let closes = {
            let mut s = self.state.lock();
            s.browser.as_mut().is_some_and(Browser::close_tab)
        };
        while closes && Instant::now() < until && self.session().is_ok_and(|s| s == session) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(closes)
    }

    /// The answer to every command: what the page is like, once it is ready.
    async fn report(&self, all: bool, until: Instant) -> Result<Answer, Answer> {
        if let Some(tab) = self.state.lock().browser.as_mut().and_then(Browser::tab) {
            tab.changed = Instant::now();
        }
        // Some time is left to read it.
        let loads = Instant::now() + LOADS;
        let loads = loads.min(until - Duration::from_secs(4));
        let quiet = loop {
            {
                let mut s = self.state.lock();
                let none = s.none();
                let browser = s.browser.as_mut().ok_or_else(|| no(none))?;
                let session = browser.tab().ok_or_else(|| no(NONE))?.session.clone();
                if let Some(why) = browser.hindered(&session, "") {
                    return Err(no(why));
                }
                let tab = browser.tab().ok_or_else(|| no(NONE))?;
                if tab.is_quiet() {
                    break true;
                }
            }
            if Instant::now() > loads {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let text = self.read(all, until).await?;
        let mut s = self.state.lock();
        let mut lines = vec![];
        if !quiet {
            lines.push("Still loading.".into());
        }
        if std::mem::take(&mut s.news) {
            lines.push("The user has used the browser since your last command.".into());
        }
        lines.append(&mut s.notes);
        lines.push(text);
        Ok(Answer::new(0, lines.join("\n")))
    }

    /// The page as text. From now on the agent knows these numbers.
    pub(super) async fn read(&self, all: bool, until: Instant) -> Result<String, Answer> {
        let session = self.session()?;
        let (title, read, torn) = {
            let _one = self.reads.lock().await;
            self.switch(&session, true, until).await?;
            let read = self.pieces(&session, all, until).await;
            let _ = self.switch(&session, false, until).await;
            read?
        };
        let mut s = self.state.lock();
        let tab = s.browser.as_mut().and_then(Browser::tab);
        let tab = tab.filter(|t| t.session == session);
        let tab = tab.ok_or_else(|| no(CHANGED))?;
        tab.controls = read.controls;
        let url = short(&tab.url, 500);
        let mut text = fenced(&format!("{title}\n{url}\n{}", read.text));
        if torn {
            text += "\nThe page changed while it was read, so something may be missing.";
        }
        if read.cut {
            text += match all {
                true => {
                    "\nThis is not all: \"--all\" prints at most 100,000 characters, and reads for at most 15 seconds."
                }
                false => "\nThis is not all. \"ade browse read --all\" prints more.",
            };
        }
        Ok(text)
    }

    /// Puts a picture of the page where the agent can look at it.
    pub(super) async fn picture(&self, until: Instant) -> Option<String> {
        let session = self.session().ok()?;
        let how = json!({"format": "png"});
        let shot = self.call(&session, "Page.captureScreenshot", how, until);
        let shot = shot.await.ok()?;
        let png = BASE64_STANDARD.decode(shot["data"].as_str()?).ok()?;
        let path = self.core.setup.command.with_file_name("browser.png");
        private(&path, &png).ok()?;
        Some(path.display().to_string())
    }
}

fn nodes(mut reply: Value) -> Vec<Value> {
    match reply["nodes"].take() {
        Value::Array(nodes) => nodes,
        _ => vec![],
    }
}

/// The middle of four corners, if there is something between them.
fn middle(quad: &Value) -> Option<(f64, f64)> {
    let at = |i: usize| quad[i].as_f64();
    let (x, y) = ((at(0)? + at(4)?) / 2.0, (at(1)? + at(5)?) / 2.0);
    let area = (at(4)? - at(0)?) * (at(5)? - at(1)?);
    (area.abs() > 1.0).then_some((x, y))
}
