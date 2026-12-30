//! What the agent does in the browser, and what it hears about the page.

use super::read::Control;
use super::*;
use crate::text::{one_line, short};

/// How long a page may take to be ready.
const LOADS: Duration = Duration::from_secs(20);
const STARTS: Duration = Duration::from_secs(15);
/// The agent keeps still for so long after the person did something.
const IN_USE: Duration = Duration::from_secs(2);

/// Prepares a field for a text, or enters what cannot be typed.
const FILL: &str = r"function (text) {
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
                return Err(no(if s.trouble.is_none() { NONE } else { ENDED }));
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
        let asked = {
            let s = self.state.lock();
            s.browser.as_ref().and_then(|b| b.question(&session))
        };
        let all = matches!(wish, Wish::Read { all: true });
        match (&asked, &wish) {
            (Some(_), Wish::Yes | Wish::No) => {}
            (Some(question), _) => return Err(no(question)),
            (None, Wish::Yes | Wish::No) => return Err(no("the page asks nothing.")),
            _ => {}
        }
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
            Wish::Yes | Wish::No => {
                let how = json!({"accept": matches!(wish, Wish::Yes)});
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
            Ok(reply) => reply.unwrap_or_else(|_| Err(Failed::Stopped(ENDED.into()))),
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
        let browser = s.browser.as_mut().ok_or_else(|| no(ENDED))?;
        let tab = browser.tab().ok_or_else(|| no(NONE))?;
        Ok(tab.session.clone())
    }

    fn order(&self, session: &str, method: &str, params: Value) -> oneshot::Receiver<Reply> {
        let mut s = self.state.lock();
        let Some(browser) = &mut s.browser else {
            return oneshot::channel().1;
        };
        // The page stands still while it asks, and would not answer.
        if let Some(question) = browser.question(session)
            && method != ANSWERS
        {
            let (tell, wait) = oneshot::channel();
            let _ = tell.send(Err(Failed::Stopped(question)));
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
        let until = until.min(Instant::now() + REACTS);
        let stopped = |why: &str| Err(Failed::Stopped(why.into()));
        let reply = self.order(session, method, params);
        match tokio::time::timeout_at(until, reply).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => stopped(ENDED),
            Err(_) => stopped("the page does not react. \"ade browse URL\" opens another one."),
        }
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
        let tree = self.tree(session, until).await?;
        let mut found = read::read(&tree, true).controls;
        found.retain(|c| c.name == what);
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(no(
                "there is no control with this name. \"ade browse read\" shows them.",
            )),
            _ => Err(no("several controls have this name. Use a number.")),
        }
    }

    async fn tree(&self, session: &str, until: Instant) -> Result<Value, Answer> {
        let tree = self.call(session, "Accessibility.getFullAXTree", json!({}), until);
        or_changed(tree.await)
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
                let browser = s.browser.as_mut().ok_or_else(|| no(ENDED))?;
                let tab = browser.tab().ok_or_else(|| no(NONE))?;
                if let Some(question) = &tab.question {
                    return Err(no(question.told()));
                }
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
        let tree = self.tree(&session, until).await?;
        let read = read::read(&tree, all);
        let title = tree["nodes"][0]["name"]["value"].as_str();
        let title = one_line(title.unwrap_or_default());
        let mut s = self.state.lock();
        let tab = s.browser.as_mut().and_then(Browser::tab);
        let tab = tab.filter(|t| t.session == session);
        let tab = tab.ok_or_else(|| no(CHANGED))?;
        tab.controls = read.controls;
        let url = short(&tab.url, 500);
        let mut text = fenced(&format!("{title}\n{url}\n{}", read.text));
        if read.cut {
            text += "\nThis is not all. \"ade browse read --all\" prints the rest too.";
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

/// The middle of four corners, if there is something between them.
fn middle(quad: &Value) -> Option<(f64, f64)> {
    let at = |i: usize| quad[i].as_f64();
    let (x, y) = ((at(0)? + at(4)?) / 2.0, (at(1)? + at(5)?) / 2.0);
    let area = (at(4)? - at(0)?) * (at(5)? - at(1)?);
    (area.abs() > 1.0).then_some((x, y))
}
