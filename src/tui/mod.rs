use crate::{
    domain::*,
    orca::{Process, Unknown, receipt},
};
use anyhow::Result;
use crossterm::{
    event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode::*, KeyModifiers},
    execute,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::stdout,
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
mod edit;
mod item;
mod view;
use edit::Draft;

enum Update {
    Capabilities(Support),
    Progress(Progress),
    List(Result<Inbox>),
    Detail(String, u64, Result<Value>),
    Sent(Box<Delivery>, Result<Value>),
    Wait(String, Result<Value>),
}
struct Delivery {
    row: Row,
    action: Action,
    text: String,
    retry: Option<String>,
}
struct App {
    choices: item::Choices,
    question: Value,
    data: Inbox,
    tab: usize,
    index: usize,
    right: bool,
    tools: bool,
    help: bool,
    notify: bool,
    support: Support,
    history_checked: bool,
    detail: Value,
    epoch: u64,
    reading: bool,
    loading: Option<String>,
    loaded: bool,
    list_error: Option<String>,
    deferred: Option<Inbox>,
    next_list: Option<Instant>,
    next_read: Instant,
    start: Instant,
    scroll: Option<usize>,
    bottom: usize,
    drafts: HashMap<String, Draft>,
    editing: Option<Action>,
    sending: bool,
    pending: Option<Delivery>,
    status: String,
    environment: String,
}
impl App {
    fn new(environment: String) -> Self {
        let now = Instant::now();
        Self {
            choices: item::Choices::default(),
            question: Value::Null,
            data: Inbox::default(),
            tab: 0,
            index: 0,
            right: false,
            tools: false,
            help: false,
            notify: false,
            support: Support::Checking,
            history_checked: false,
            detail: Value::Null,
            epoch: 0,
            reading: false,
            loading: None,
            loaded: false,
            list_error: None,
            deferred: None,
            next_list: Some(now),
            next_read: now,
            start: now,
            scroll: None,
            bottom: 0,
            drafts: HashMap::new(),
            editing: None,
            sending: false,
            pending: None,
            status: String::new(),
            environment,
        }
    }
    fn rows(&self) -> impl Iterator<Item = &Row> {
        let mut groups: Vec<Vec<&Row>> = Vec::new();
        let mut indices = HashMap::new();
        for row in self.data.rows.iter().filter(|r| r.visible(self.tab)) {
            let index = *indices.entry(row.bot.address()).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[index].push(row);
        }
        groups.into_iter().flatten()
    }
    fn selected(&self) -> Option<&Row> {
        self.rows().nth(self.index)
    }
    fn key(&self) -> String {
        self.selected().map(Row::key).unwrap_or_default()
    }
    fn reset(&mut self) {
        self.choices = item::Choices::default();
        self.question = Value::Null;
        self.epoch += 1;
        self.detail = Value::Null;
        self.scroll = if self.active_item().is_some() {
            Some(0)
        } else {
            None
        };
        self.reading = false;
        self.next_read = Instant::now();
        self.start = Instant::now();
    }
    fn poll(&mut self, c: &Process, run: &Option<String>, tx: &UnboundedSender<Update>) {
        let now = Instant::now();
        if self.editing.is_none()
            && let Some(data) = self.deferred.take()
        {
            self.replace(data);
        }
        self.sync_choices();
        if self.begin_list(now) {
            let (c, tx, run) = (c.clone(), tx.clone(), run.clone());
            tokio::spawn(async move {
                let result = inbox(&c, run.as_deref(), |p| {
                    let _ = tx.send(Update::Progress(p));
                })
                .await;
                let _ = tx.send(Update::List(result));
            });
        }
        if !self.reading
            && now >= self.next_read
            && let Some(row) = self.selected()
            && matches!(row.target, Target::Chat(_) | Target::Item(_))
        {
            let (target, key, epoch) = (row.target.clone(), row.key(), self.epoch);
            let after = self.detail["events"]
                .as_array()
                .and_then(|a| a.last())
                .and_then(|v| v["id"].as_str())
                .map(String::from);
            self.reading = true;
            self.next_read = now + Duration::from_secs(2);
            let (c, tx) = (c.clone(), tx.clone());
            tokio::spawn(async move {
                let _ = tx.send(Update::Detail(
                    key,
                    epoch,
                    detail(&c, &target, after.as_deref()).await,
                ));
            });
        }
    }
    fn begin_list(&mut self, now: Instant) -> bool {
        if self.loading.is_some()
            || self.next_list.is_none_or(|due| now < due)
            || self.editing.is_some()
        {
            return false;
        }
        self.next_list = None;
        self.loading = Some("Loading bots…".into());
        true
    }

    fn replace(&mut self, mut data: Inbox) {
        let key = self.key();
        let selected = self.selected().map(|row| row.bot.clone());
        data.retain_failed(&self.data.rows);
        for row in &self.data.rows {
            if matches!(row.target, Target::Bot)
                && (self.drafts.contains_key(&draft_key(row, Action::New))
                    || self
                        .pending
                        .as_ref()
                        .is_some_and(|d| d.row.key() == row.key())
                    || (self.right && key == row.key()))
                && data
                    .rows
                    .iter()
                    .any(|r| matches!(r.target, Target::Chat(_)) && r.bot.same_address(&row.bot))
                && !data.rows.iter().any(|r| r.key() == row.key())
            {
                data.rows.push(row.clone());
            }
        }
        if self.loaded {
            let old: HashMap<_, _> = self
                .data
                .rows
                .iter()
                .map(|r| (r.key(), (r.updated, r.unread)))
                .collect();
            for r in &mut data.rows {
                if matches!(r.target, Target::Chat(_)) {
                    let id = r.key();
                    r.unread = id != key
                        && (r.unread
                            || old
                                .get(&id)
                                .is_none_or(|(time, unread)| *unread || r.updated > *time));
                }
            }
            data.rows.sort_by_key(Row::priority);
        }
        if self.loaded
            && self.notify
            && data.rows.iter().any(|r| {
                r.visible(0)
                    && self
                        .data
                        .rows
                        .iter()
                        .all(|old| old.key() != r.key() || old.updated < r.updated)
            })
        {
            print!("\x07");
        }
        self.list_error = None;
        self.loaded = true;
        self.data = data;
        let pos = self.rows().position(|r| r.key() == key);
        self.index = pos
            .or_else(|| {
                let old = selected.as_ref()?;
                self.rows().position(|r| {
                    matches!(&r.target, Target::Chat(c) if !c.closed) && r.bot.same_address(old)
                })
            })
            .unwrap_or_default();
        if pos.is_none() {
            self.right = false;
            self.reset();
        }
    }

    fn apply(&mut self, u: Update, c: &Process, tx: &UnboundedSender<Update>) {
        match u {
            Update::Capabilities(value) => self.support = value,
            Update::Progress(Progress::Directory(rows)) => {
                self.loading = Some(format!("Loading details · {} bots", rows.len()));
                if self.data.rows.is_empty() {
                    self.data.rows = rows;
                }
            }
            Update::Progress(Progress::Details(done, total)) => {
                self.loading = Some(format!("Loading details · {done}/{total} bots"));
            }
            Update::List(result) => {
                self.loading = None;
                self.next_list
                    .get_or_insert_with(|| Instant::now() + Duration::from_secs(7));
                match result {
                    Ok(data) if self.editing.is_some() => self.deferred = Some(data),
                    Ok(data) => self.replace(data),
                    Err(e) => self.list_error = Some(e.to_string()),
                }
            }
            Update::Detail(key, epoch, result) if epoch == self.epoch && key == self.key() => {
                self.reading = false;
                match result {
                    Ok(mut data) => {
                        if let Some(events) = data["events"].as_array_mut()
                            && let Some(old) = self.detail["events"].as_array_mut()
                        {
                            old.append(events);
                            *events = std::mem::take(old);
                        }
                        self.detail = data;
                    }
                    Err(e) => self.status = e.to_string(),
                }
            }
            Update::Detail(..) => {}
            Update::Sent(d, result) => {
                self.sending = false;
                match result {
                    Ok(value) => {
                        self.drafts.remove(&draft_key(&d.row, d.action));
                        self.status = format!("Accepted {}", receipt(&value).unwrap_or_default());
                        self.next_list = Some(Instant::now());
                        self.next_read = Instant::now();
                        if matches!(d.action, Action::Send | Action::Now)
                            && matches!(d.row.target, Target::Chat(_))
                            && self.support.check(&d.row, d.action, true, false).is_ok()
                            && let Some(id) = receipt(&value)
                        {
                            let (id, c, tx) = (id.to_owned(), c.clone(), tx.clone());
                            tokio::spawn(async move {
                                let _ = tx.send(Update::Wait(id.clone(), wait(&c, &id).await));
                            });
                        }
                    }
                    Err(e) => {
                        self.status = e.to_string();
                        let mut d = *d;
                        if let Some(err) = e.downcast_ref::<Unknown>()
                            && d.retry.is_none()
                            && self.support.can_retry(&d.row, d.action)
                        {
                            d.retry = err.request.clone();
                        }
                        if e.is::<Unknown>() || d.retry.is_some() {
                            self.history_checked = false;
                            self.next_read = Instant::now();
                            self.pending = Some(d);
                        }
                    }
                }
            }
            Update::Wait(id, r) => {
                self.status = format!(
                    "{id} {}",
                    r.map(|v| v.to_string())
                        .unwrap_or_else(|e| format!("{e:#}"))
                );
                self.next_read = Instant::now();
            }
        }
    }
    fn submit(&mut self, d: Delivery, c: &Process, tx: &UnboundedSender<Update>) {
        if self.sending || self.pending.is_some() {
            return;
        }
        if let Err(e) = self
            .support
            .check(&d.row, d.action, false, d.retry.is_some())
        {
            self.status = e.to_string();
            if d.retry.is_some() {
                self.pending = Some(d);
            }
            return;
        }
        self.sending = true;
        self.editing = None;
        self.status = "Sending…".into();
        let (tx, c) = (tx.clone(), c.clone());
        tokio::spawn(async move {
            let result = send(&c, &d.row, d.action, &d.text, d.retry.as_deref()).await;
            let _ = tx.send(Update::Sent(Box::new(d), result));
        });
    }
    fn event(&mut self, event: Event, c: &Process, tx: &UnboundedSender<Update>) -> Result<bool> {
        if let Some(action) = self.editing {
            let row = self.selected().unwrap().clone();
            let draft = self.drafts.entry(draft_key(&row, action)).or_default();
            match event {
                Event::Paste(s) => draft.insert(&s.replace("\r\n", "\n").replace('\r', "\n")),
                Event::Key(k) if k.is_press() => {
                    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                    match k.code {
                        Esc => self.editing = None,
                        Char('e') if ctrl => {
                            if let Err(e) = draft.editor() {
                                if e.is::<edit::Reentry>() {
                                    return Err(e);
                                }
                                self.status = e.to_string();
                            }
                        }
                        Char('s' | 'x') if ctrl => {
                            let mut action = action;
                            if k.code == Char('x') {
                                if action == Action::Mail {
                                    self.status = "Steering requires agent send --text-file".into();
                                    return Ok(false);
                                }
                                if action != Action::Send || !matches!(row.target, Target::Chat(_))
                                {
                                    return Ok(false);
                                }
                                action = Action::Now;
                            }
                            let text = draft.message();
                            if !text.trim().is_empty() {
                                self.submit(
                                    Delivery {
                                        row,
                                        action,
                                        text,
                                        retry: None,
                                    },
                                    c,
                                    tx,
                                );
                            }
                        }
                        _ if !ctrl => draft.key(k.code),
                        _ => {}
                    }
                }
                _ => {}
            }
            return Ok(false);
        }
        let Event::Key(k) = event else {
            return Ok(false);
        };
        if !k.is_press() {
            return Ok(false);
        }
        if self.help {
            self.help = false;
            return Ok(false);
        }
        if self.right && self.item_key(k.code) {
            return Ok(false);
        }
        let count = self.rows().count();
        let old = self.key();
        match k.code {
            Char('q') if !self.sending => return Ok(true),
            Char('?') => self.help = true,
            Char('N') => self.notify = !self.notify,
            Char('t') => self.tools = !self.tools,
            Char('r') => {
                self.next_list = Some(Instant::now());
                self.next_read = Instant::now()
            }
            Char('1'..='3') => {
                if let Char(ch) = k.code {
                    self.tab = ch as usize - '1' as usize;
                    self.index = 0;
                    self.right = false
                }
            }
            Char('b') | Tab if count > 0 => self.right = !self.right,
            Char('h') | Left | Esc => self.right = false,
            Char('l') | Right | Enter if count > 0 => self.right = true,
            Char('G') if self.right => self.scroll = None,
            Char('g') if self.right => self.scroll = Some(0),
            Char('G') => self.index = count.saturating_sub(1),
            Char('g') => self.index = 0,
            Char('j' | 'k') | Up | Down | PageUp | PageDown => {
                let amount = if matches!(k.code, PageUp | PageDown) {
                    10
                } else {
                    1
                };
                let delta = if matches!(k.code, Char('j') | Down | PageDown) {
                    amount
                } else {
                    -amount
                };
                if self.right {
                    let y = self
                        .scroll
                        .unwrap_or(self.bottom)
                        .saturating_add_signed(delta);
                    self.scroll = (y < self.bottom).then_some(y);
                } else {
                    self.index = self
                        .index
                        .saturating_add_signed(delta)
                        .min(count.saturating_sub(1));
                }
            }
            Char('R')
                if !self.sending
                    && self
                        .pending
                        .as_ref()
                        .is_some_and(|d| d.retry.is_some() && d.row.key() == old) =>
            {
                let d = self.pending.take().unwrap();
                self.submit(d, c, tx);
            }
            Char('H') if self.pending.is_some() => self.history_checked = true,
            Char('D') if self.history_checked => {
                self.pending = None;
                self.history_checked = false;
                self.status.clear();
            }
            Char(ch @ ('n' | 'i' | 'm'))
                if !self.sending && self.pending.is_none() && count > 0 =>
            {
                let action = match ch {
                    'n' => Action::New,
                    'm' => Action::Mail,
                    _ => Action::Send,
                };
                let row = self.selected().unwrap();
                match self.support.check(row, action, false, false) {
                    Err(e) => self.status = e.to_string(),
                    Ok(()) => {
                        let key = draft_key(row, action);
                        self.right = true;
                        self.drafts.entry(key).or_default().answer.clear();
                        self.editing = Some(action);
                    }
                }
            }
            _ => {}
        }
        if old != self.key() {
            self.reset()
        }
        Ok(false)
    }
}
fn draft_key(row: &Row, action: Action) -> String {
    format!(
        "{}:{:?}",
        row.key(),
        if action == Action::Now {
            Action::Send
        } else {
            action
        }
    )
}

struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        edit::leave();
    }
}
pub async fn run(client: Process, run: Option<String>) -> Result<()> {
    let mut terminal = ratatui::init();
    let _guard = Restore;
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableBracketedPaste);
        previous(info);
    }));
    execute!(stdout(), EnableBracketedPaste)?;
    let mut app = App::new(client.environment.clone());
    let (tx, mut rx) = unbounded_channel();
    let probe = client.clone();
    let sender = tx.clone();
    tokio::spawn(async move {
        let _ = sender.send(Update::Capabilities(Support::probe(&probe).await));
    });
    loop {
        while let Ok(u) = rx.try_recv() {
            app.apply(u, &client, &tx);
        }
        app.poll(&client, &run, &tx);
        terminal.draw(|f| view::draw(f, &mut app))?;
        if event::poll(Duration::from_millis(100))? {
            let event = event::read()?;
            let editor = matches!(event,Event::Key(k) if k.code==Char('e') && k.modifiers.contains(KeyModifiers::CONTROL));
            if app.event(event, &client, &tx)? {
                break;
            }
            if editor {
                terminal.clear()?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use serde_json::json;
    fn sample() -> App {
        let mut a = App::new("lab".into());
        a.data.rows.push(Row{bot:Bot{name:"Atlas".into(),..Default::default()},target:Target::Item(json!({"uid":"one","doneMeans":"All checks pass","question":{"text":"Deploy?","options":["Go","Hold"],"recommended":2}})),title:"Release".into(),state:"needs-you".into(),updated:0,unread:false});
        a.sync_choices();
        a
    }
    #[test]
    fn choices() {
        let mut a = sample();
        a.item_key(Char(' '));
        a.item_key(Down);
        a.item_key(Char(' '));
        assert_eq!(a.choices.answer(false), "Deploy? Hold");
        let mut many = item::Choices::from(&json!({"multi":true,"options":["A","B"]}));
        many.toggle();
        many.cursor = 1;
        many.toggle();
        assert_eq!(many.answer(false), "A\nB");
    }
    #[test]
    fn panes() {
        for (w, right, detail) in [
            (110, false, true),
            (99, false, false),
            (100, false, true),
            (60, false, false),
            (60, true, true),
            (100, true, true),
        ] {
            let mut a = sample();
            a.right = right;
            let text = render(&mut a, w);
            assert_eq!(text.contains("Deploy?"), detail);
            assert_eq!(text.contains("recommended"), detail);
            assert!(text.contains("Release"));
        }
    }
    fn update(app: &mut App, change: Update) {
        let (tx, _) = unbounded_channel();
        app.apply(change, &Process::new(None, None), &tx);
    }

    fn render(app: &mut App, width: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(width, 18)).unwrap();
        t.draw(|f| view::draw(f, app)).unwrap();
        t.backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn empty_tabs_cannot_hide_the_list_and_failed_refresh_can_retry() {
        for width in [99, 100] {
            let mut a = App::new("test".into());
            let start = Instant::now();
            assert!(a.begin_list(start));
            assert!(!a.begin_list(start + Duration::from_secs(30)));
            for key in [Tab, Char('b'), Enter, Right, Char('l')] {
                press(&mut a, key);
                assert!(!a.right);
            }
            assert!(render(&mut a, width).contains("Loading bots"));
            update(&mut a, Update::List(Err(anyhow::anyhow!("offline"))));
            assert!(render(&mut a, width).contains("List failed"));
            assert!(!a.begin_list(a.next_list.unwrap() - Duration::from_secs(1)));
            press(&mut a, Char('r'));
            assert!(a.begin_list(Instant::now()));
            update(&mut a, Update::List(Ok(Inbox::default())));
            assert!(render(&mut a, width).contains("Inbox empty"));
            press(&mut a, Char('2'));
            assert!(render(&mut a, width).contains("No chats or bots"));
            assert!(!render(&mut a, width).contains("offline"));
        }
    }

    #[test]
    fn preview_selects_same_bot_and_refresh_keeps_chat_state() {
        let mut a = App::new("test".into());
        let mut b = chat().data.rows.remove(0);
        let mut first = b.clone();
        first.bot.name = "First".into();
        first.target = Target::Bot;
        b.target = Target::Bot;
        update(
            &mut a,
            Update::Progress(Progress::Directory(vec![first.clone(), b])),
        );
        for key in ['1', '2'] {
            press(&mut a, Char(key));
            assert!(render(&mut a, 99).contains("Atlas"));
        }
        press(&mut a, Down);
        let mut data = chat().data;
        data.rows.insert(0, first.clone());
        update(&mut a, Update::List(Ok(data)));
        assert_eq!(a.key(), "chat:other");
        assert!(!a.selected().unwrap().unread);
        a.scroll = Some(7);
        a.right = true;
        a.detail = json!({"entries":[1]});
        let epoch = a.epoch;
        let key = draft_key(a.selected().unwrap(), Action::Send);
        a.drafts.entry(key.clone()).or_default().insert("unsent");
        update(&mut a, Update::Progress(Progress::Directory(vec![first])));
        update(&mut a, Update::List(Err(anyhow::anyhow!("unreachable"))));
        assert_eq!(a.key(), "chat:other");
        update(&mut a, Update::List(Ok(chat().data)));
        assert_eq!(a.index, 0);
        assert_eq!(a.epoch, epoch);
        assert_eq!(a.scroll, Some(7));
        assert_eq!(a.detail["entries"], json!([1]));
        assert_eq!(a.drafts[&key].text, "unsent");
        assert!(a.right);
    }

    #[test]
    fn bot_preview_blocks_chat_actions_before_editing_or_changing_panes() {
        for key in ['i', 'm'] {
            let mut a = App::new("test".into());
            a.support = Support::Known(
                json!({"commands":[{"usage":"orca orchestration send --to","flags":["body-file","chat"]}]}),
            );
            let mut bot = chat().data.rows.remove(0);
            bot.target = Target::Bot;
            bot.state = "new".into();
            let mut second = bot.clone();
            second.bot.name = "Second".into();
            update(
                &mut a,
                Update::Progress(Progress::Directory(vec![bot.clone(), second.clone()])),
            );
            let draft = draft_key(&bot, Action::New);
            a.drafts.entry(draft.clone()).or_default().insert("keep");
            press(&mut a, Char(key));
            assert!(a.editing.is_none() && !a.right);
            assert!(render(&mut a, 40).contains("Select a chat or press n"));
            press(&mut a, Down);
            assert_eq!(a.key(), second.key());
            let mut data = chat().data;
            data.rows.push(second.clone());
            update(&mut a, Update::List(Ok(data)));
            assert_eq!(a.key(), second.key());
            assert!(a.editing.is_none() && a.deferred.is_none());
            assert_eq!(a.drafts.len(), 1);
            assert_eq!(a.drafts[&draft].text, "keep");
            assert!(a.rows().any(|r| r.key() == bot.key()));
        }
    }

    #[test]
    fn list_health_and_operation_results_remain_visible_together() {
        for width in [24, 40, 99, 100] {
            for result in ["Accepted receipt", "Operation denied", "Error **literal**"] {
                for partial in [true, false] {
                    let mut a = chat();
                    a.status = result.into();
                    let label = if partial {
                        let mut data = chat().data;
                        data.warnings.push("offline".into());
                        update(&mut a, Update::List(Ok(data)));
                        "Partial"
                    } else {
                        update(&mut a, Update::List(Err(anyhow::anyhow!("offline"))));
                        "List failed"
                    };
                    for refreshing in [false, true] {
                        if refreshing {
                            press(&mut a, Char('r'));
                            assert!(a.begin_list(Instant::now()));
                        }
                        let text = render(&mut a, width);
                        for expected in [result, label, "stale", "offline"] {
                            assert!(text.contains(expected), "{width}: {expected}");
                        }
                    }
                    update(&mut a, Update::List(Ok(chat().data)));
                    let text = render(&mut a, width);
                    assert!(text.contains(result) && !text.contains("offline"));
                }
            }
        }
    }

    #[test]
    fn refresh_during_load_queues_one_follow_up() {
        let mut a = App::new("test".into());
        assert!(a.begin_list(Instant::now()));
        for _ in 0..2 {
            press(&mut a, Char('r'));
            assert!(!a.begin_list(Instant::now()));
        }
        update(&mut a, Update::List(Ok(Inbox::default())));
        assert!(a.begin_list(Instant::now()));
        update(&mut a, Update::List(Ok(Inbox::default())));
        assert!(!a.begin_list(Instant::now()));
    }

    #[test]
    fn deferred_gate_choices_are_current_before_drawing() {
        let mut a = sample();
        assert!(a.begin_list(Instant::now()));
        a.data.rows[0].target = Target::Gate(json!({"id":"g","options":["accept"]}));
        a.sync_choices();
        a.right = true;
        a.editing = Some(Action::Send);
        assert_eq!(a.choices.options[0].label, "accept");
        let mut data = sample().data;
        data.rows[0].target = Target::Gate(json!({"id":"g","options":["defer"]}));
        update(&mut a, Update::List(Ok(data)));
        press(&mut a, Esc);
        let (tx, _) = unbounded_channel();
        a.poll(&Process::new(None, None), &None, &tx);
        assert_eq!(a.choices.options[0].label, "defer");
    }

    #[test]
    fn completion_during_edit_keeps_new_chat_draft_on_bot() {
        let mut a = chat();
        assert!(a.begin_list(Instant::now()));
        a.data.rows[0].target = Target::Bot;
        a.right = true;
        a.editing = Some(Action::New);
        let key = draft_key(a.selected().unwrap(), Action::New);
        press(&mut a, Char('x'));
        update(&mut a, Update::List(Ok(chat().data)));
        assert_eq!(a.data.rows.len(), 1);
        press(&mut a, Esc);
        let (tx, _) = unbounded_channel();
        a.poll(&Process::new(None, None), &None, &tx);
        assert_eq!(a.data.rows.len(), 2);
        assert!(matches!(a.selected().unwrap().target, Target::Bot));
        assert_eq!(a.drafts[&key].text, "x");
    }

    #[test]
    fn stale_and_delta() {
        let mut a = sample();
        let c = Process::new(None, None);
        let (tx, _) = unbounded_channel();
        a.reset();
        a.apply(
            Update::Detail(a.key(), 0, Ok(json!({"events":[1]}))),
            &c,
            &tx,
        );
        assert!(a.detail.is_null());
        for id in [2, 3] {
            a.apply(
                Update::Detail(a.key(), 1, Ok(json!({"events":[id]}))),
                &c,
                &tx,
            );
        }
        assert_eq!(a.detail["events"], json!([2, 3]));
    }
    #[test]
    fn unicode_edit() {
        let mut draft = Draft::default();
        draft.insert("abc\n日本語");
        draft.key(Left);
        draft.key(Backspace);
        draft.key(Up);
        draft.insert("★");
        assert_eq!(draft.text, "a★bc\n日語");
    }
    fn press(a: &mut App, code: event::KeyCode) {
        let c = Process::new(Some("/nonexistent-orca-test".into()), None);
        let (tx, _) = unbounded_channel();
        let mods = if code == Char('s') {
            KeyModifiers::CONTROL
        } else {
            KeyModifiers::NONE
        };
        a.event(Event::Key(event::KeyEvent::new(code, mods)), &c, &tx)
            .unwrap();
    }
    #[test]
    fn review_replaces_only_choice() {
        let mut a = sample();
        a.right = true;
        for k in [Enter, Char('!'), Esc, Down, Enter] {
            press(&mut a, k);
        }
        let d = a.drafts.values().next().unwrap();
        assert_eq!(d.text, "!");
        assert_eq!(d.message(), "Deploy? Hold\n!");
        press(&mut a, Esc);
        press(&mut a, Char('i'));
        assert_eq!(a.drafts.values().next().unwrap().message(), "!");
    }
    fn failed(a: &mut App, request: Option<&str>) {
        let c = Process::new(None, None);
        let (tx, _) = unbounded_channel();
        let d = Delivery {
            row: a.selected().unwrap().clone(),
            action: Action::Send,
            text: "original".into(),
            retry: None,
        };
        let err = Unknown {
            request: request.map(String::from),
            reason: "timeout".into(),
        };
        a.apply(Update::Sent(Box::new(d), Err(err.into())), &c, &tx);
    }
    #[test]
    fn bot_groups_keep_priority_selection_and_visible_labels() {
        let mut a = chat();
        let mut data = chat().data;
        let mut middle = data.rows[0].clone();
        middle.bot.name = "Beacon".into();
        middle.target = Target::Chat(Chat {
            id: "middle".into(),
            ..Default::default()
        });
        data.rows.push(middle);
        for i in 0..8 {
            let mut row = data.rows[0].clone();
            row.target = Target::Chat(Chat {
                id: format!("extra{i}"),
                closed: i == 7,
                ..Default::default()
            });
            data.rows.push(row);
        }
        a.replace(data);
        for tab in ['1', '2'] {
            press(&mut a, Char(tab));
            let text = render(&mut a, 60);
            assert_eq!(text.matches("Atlas").count(), 1);
            assert!(text.contains("↳"));
            press(&mut a, Down);
            assert_eq!(a.key(), "chat:extra0");
            press(&mut a, Char('G'));
            assert_eq!(a.key(), "chat:middle");
            let text = render(&mut a, 60);
            assert!(text.contains("Atlas") && text.contains("Beacon"));
            press(&mut a, Up);
            assert_eq!(
                a.key(),
                if tab == '1' {
                    "chat:extra6"
                } else {
                    "chat:extra7"
                }
            );
        }
    }

    fn chat() -> App {
        let mut a = sample();
        a.data.rows[0].target = Target::Chat(Chat {
            id: "other".into(),
            ..Default::default()
        });
        a
    }
    #[test]
    fn probe_blocks_both_entry_and_submission() {
        for support in [
            Support::Checking,
            Support::Failed,
            Support::Known(json!({"commands":[]})),
        ] {
            let mut a = chat();
            a.support = support;
            press(&mut a, Char('i'));
            assert!(a.editing.is_none());
            a.editing = Some(Action::Send);
            press(&mut a, Char('a'));
            press(&mut a, Char('s'));
            assert!(!a.sending);
        }
    }
    #[test]
    fn unknown_blocks_reentry_and_item_retries() {
        for mut a in [sample(), chat()] {
            a.right = true;
            failed(&mut a, Some("r1"));
            assert!(a.pending.as_ref().unwrap().retry.is_none());
            for k in [
                Char('D'),
                Char('R'),
                Enter,
                Char('d'),
                Char('c'),
                Char('n'),
                Char('m'),
                Char('i'),
                Char('s'),
            ] {
                press(&mut a, k);
            }
            assert!(a.pending.is_some() && !a.sending && a.editing.is_none());
            press(&mut a, Char('H'));
            press(&mut a, Char('D'));
            assert!(a.pending.is_none());
        }
    }
    #[test]
    fn replay_is_bound_to_original_target_and_payload() {
        let mut a = chat();
        a.support = Support::Known(
            json!({"commands":[{"usage":"orca agent send <id>","flags":["text-file","retry-request"]}]}),
        );
        failed(&mut a, None);
        press(&mut a, Char('R'));
        assert!(a.pending.as_ref().unwrap().retry.is_none());
        failed(&mut a, Some("r1"));
        a.data.rows.push(sample().data.rows.remove(0));
        a.index = 1;
        press(&mut a, Char('R'));
        let d = a.pending.as_ref().unwrap();
        assert_eq!(d.row.key(), "chat:other");
        assert_eq!(d.retry.as_deref(), Some("r1"));
        assert_eq!(d.text, "original");
        assert_eq!(d.action, Action::Send);
    }
}
