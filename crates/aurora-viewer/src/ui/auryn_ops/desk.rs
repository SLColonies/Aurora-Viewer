//! The Welcome Desk in AURYN // OPS (concept C, picked by Samuel on 11 Dec
//! 2026; auryn/brain/hud-concepts/crm-hud): the website's Today list of new
//! players, read from `/api/desk/hud` with the key `docs/desk-hud-key.sh`
//! wrote to `~/.config/auryn/desk-hud-key`, and the few things he does from
//! it written back through the same route.
//!
//! The website decides everything: the order (blocked first, then the
//! longest waiting), who is on the list and why, and what a write may do.
//! This only draws it and posts his clicks.
//!
//! - Nothing here messages a player. "Draft IM" asks Auryn in the agent
//!   chat; Samuel copies the draft and sends it himself. A teleport offer
//!   opens the viewer's own offer box, which he sends.
//! - An avatar key is in the feed for the radar and the teleport offer only.
//!   It is never drawn.
//!
//! A thread fetches the feed every minute and after each write; the frame
//! only takes what it sends. Every write it makes is also a line in
//! `<brain>/desk/journal.jsonl` (no keys), which Auryn's end-of-day summary
//! reads, as are the players the radar saw near Samuel.

use serde::Deserialize;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::{Duration, SystemTime};

/// How often the list is read when nothing is written.
const EVERY: Duration = Duration::from_secs(60);
/// Longest a request may take.
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Reason {
    pub code: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Ticket {
    pub label: String,
    pub number: Option<u64>,
    pub waiting: bool,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Missed {
    pub id: u64,
    pub title: String,
    pub starts_at: String,
}

/// One person on Today.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Item {
    #[serde(rename = "ref")]
    pub reference: String,
    pub name: String,
    pub stage: String,
    pub stage_label: String,
    pub outreach: Option<String>,
    pub next_action: Option<String>,
    pub next_action_on: Option<String>,
    pub owner: Option<String>,
    pub mine: bool,
    pub waiting_days: u32,
    pub ticket: Option<Ticket>,
    pub at_risk: bool,
    pub reasons: Vec<Reason>,
    pub blocked: bool,
    pub here: bool,
    pub is_new: bool,
    pub joined: Option<String>,
    pub missed: Option<Missed>,
    pub rev: i64,
    /// For the radar and a teleport offer. Never drawn.
    pub avatar_key: Option<String>,
}

/// Somebody the Desk is working, with an avatar: what the radar matches.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Person {
    #[serde(rename = "ref")]
    pub reference: String,
    pub name: String,
    pub stage: String,
    pub stage_label: String,
    pub next_action: Option<String>,
    pub owner: Option<String>,
    pub mine: bool,
    pub here: bool,
    pub at_risk: bool,
    pub avatar_key: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Counts {
    pub today: u32,
    pub blocked: u32,
    pub here: u32,
    pub mine: u32,
    pub unassigned: u32,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Feed {
    pub ok: bool,
    pub as_of: String,
    pub reached_game: bool,
    pub me: String,
    pub today: Vec<Item>,
    pub people: Vec<Person>,
    pub counts: Counts,
}

impl Feed {
    pub fn parse(text: &str) -> Result<Feed, serde_json::Error> {
        serde_json::from_str(text)
    }
}

/// The pill of a row: what the concept picture shows (NEW, NO-SHOW, QUIET
/// 7d, TICKET), else the stage.
#[derive(Debug, Clone, PartialEq)]
pub enum Pill {
    Ticket,
    Overdue,
    NoShow,
    Quiet(u32),
    New,
    Stage(String),
}

pub fn pill(item: &Item) -> Pill {
    let has = |c: &str| item.reasons.iter().any(|r| r.code == c);
    if has("support") {
        Pill::Ticket
    } else if has("overdue") {
        Pill::Overdue
    } else if has("no_show") {
        Pill::NoShow
    } else if has("untouched_14") || has("untouched_7") {
        Pill::Quiet(item.waiting_days)
    } else if has("new") {
        Pill::New
    } else {
        Pill::Stage(item.stage_label.clone())
    }
}

/// The line under a name: why they are here, then their next step.
pub fn sub_line(item: &Item) -> String {
    let why = item.reasons.first().map(|r| r.text.as_str()).unwrap_or("");
    match item.next_action.as_deref().filter(|s| !s.is_empty()) {
        Some(next) if !why.is_empty() => format!("{why} · next: {next}"),
        Some(next) => format!("next: {next}"),
        None => why.to_owned(),
    }
}

/// What "Draft IM" asks Auryn: the person, why they are on the list, and
/// their next step. Names only, never a key.
pub fn draft_request(name: &str, stage: &str, why: &str, next: Option<&str>) -> String {
    let mut s = format!("Draft an IM for {name} ({stage}");
    if !why.is_empty() {
        s.push_str(&format!("; {why}"));
    }
    if let Some(n) = next.filter(|n| !n.is_empty()) {
        s.push_str(&format!("; next: {n}"));
    }
    s.push_str("). I'll send it myself.");
    s
}

// ---------------------------------------------------------------- the radar

/// Somebody on the Desk, as the radar and the arrivals know them.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub reference: String,
    pub name: String,
    pub stage_label: String,
    /// The first reason they are on Today; empty for someone the Desk only works.
    pub why: String,
    pub next: Option<String>,
}

impl Found {
    fn of_item(i: &Item) -> Self {
        Found {
            reference: i.reference.clone(),
            name: i.name.clone(),
            stage_label: i.stage_label.clone(),
            why: i.reasons.first().map(|r| r.text.clone()).unwrap_or_default(),
            next: i.next_action.clone().filter(|n| !n.is_empty()),
        }
    }

    fn of_person(p: &Person) -> Self {
        Found {
            reference: p.reference.clone(),
            name: p.name.clone(),
            stage_label: p.stage_label.clone(),
            why: String::new(),
            next: p.next_action.clone().filter(|n| !n.is_empty()),
        }
    }

    /// What "Draft hello" asks Auryn.
    pub fn hello_request(&self, near: Option<f32>) -> String {
        let mut why = self.why.clone();
        let place = match near {
            Some(m) => format!("is {} m from me right now", m.round() as i64),
            None => "just came online".to_owned(),
        };
        why = if why.is_empty() { place } else { format!("{place}; {why}") };
        draft_request(&self.name, &self.stage_label, &why, self.next.as_deref()).replacen("Draft an IM for", "Draft a hello for", 1)
    }
}

impl Feed {
    /// The person with this avatar key, from Today first (it carries why).
    pub fn by_key(&self, key: &str) -> Option<Found> {
        let same = |k: &Option<String>| k.as_deref().is_some_and(|k| k.eq_ignore_ascii_case(key));
        if let Some(i) = self.today.iter().find(|i| same(&i.avatar_key)) {
            return Some(Found::of_item(i));
        }
        self.people.iter().find(|p| same(&p.avatar_key)).map(Found::of_person)
    }

    /// Everyone the feed says is in-world now, by ref.
    fn here(&self) -> std::collections::HashMap<String, Found> {
        let mut out: std::collections::HashMap<String, Found> = self
            .people
            .iter()
            .filter(|p| p.here)
            .map(|p| (p.reference.clone(), Found::of_person(p)))
            .collect();
        for i in self.today.iter().filter(|i| i.here) {
            out.insert(i.reference.clone(), Found::of_item(i));
        }
        out
    }
}

/// A greeting worth a toast: who, and how far (None: came online).
#[derive(Debug, Clone, PartialEq)]
pub struct Greet {
    pub who: Found,
    pub near: Option<f32>,
}

/// Decides when a Desk player near Samuel, or newly online, is worth a toast:
/// once per person in `AGAIN` seconds, whichever way they turned up.
#[derive(Debug, Default)]
pub struct Greeter {
    /// ref -> when they were last put to him (seconds since the epoch).
    last: std::collections::HashMap<String, f64>,
    /// Who the previous feed said was in-world; None before the first.
    here: Option<std::collections::HashSet<String>>,
}

impl Greeter {
    /// Twelve hours: a neighbour he passes all evening is one toast.
    pub const AGAIN: f64 = 12.0 * 3600.0;

    fn due(&mut self, reference: &str, now: f64) -> bool {
        match self.last.get(reference) {
            Some(at) if now - at < Self::AGAIN => false,
            _ => {
                self.last.insert(reference.to_owned(), now);
                true
            }
        }
    }

    /// The Desk players among those nearby (key, metres) within `radius`,
    /// nearest first, who have not been put to him lately.
    pub fn near(&mut self, feed: &Feed, nearby: &[(String, f32)], radius: f32, now: f64) -> Vec<Greet> {
        let mut found: Vec<(Found, f32)> = nearby
            .iter()
            .filter(|(_, m)| *m <= radius)
            .filter_map(|(k, m)| feed.by_key(k).map(|f| (f, *m)))
            .collect();
        found.sort_by(|a, b| a.1.total_cmp(&b.1));
        found
            .into_iter()
            .filter(|(f, _)| self.due(&f.reference, now))
            .map(|(who, m)| Greet { who, near: Some(m) })
            .collect()
    }

    /// Who came online since the last feed. The first feed only learns who
    /// is there: no toast for everyone already in.
    pub fn arrived(&mut self, feed: &Feed, now: f64) -> Vec<Greet> {
        let here = feed.here();
        let before = self.here.replace(here.keys().cloned().collect());
        let Some(before) = before else { return Vec::new() };
        let mut out: Vec<Found> = here.into_values().filter(|f| !before.contains(&f.reference)).collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out.into_iter()
            .filter(|f| self.due(&f.reference, now))
            .map(|who| Greet { who, near: None })
            .collect()
    }
}

// ---------------------------------------------------------------- writes

/// A write: the route's `action`, the person's ref, and its own fields.
#[derive(Debug, Clone)]
pub struct Post {
    pub action: &'static str,
    pub reference: String,
    pub name: String,
    pub fields: serde_json::Map<String, serde_json::Value>,
}

impl Post {
    pub fn new(action: &'static str, item: &Item) -> Self {
        Self {
            action,
            reference: item.reference.clone(),
            name: item.name.clone(),
            fields: serde_json::Map::new(),
        }
    }

    pub fn with(mut self, key: &str, value: impl Into<serde_json::Value>) -> Self {
        self.fields.insert(key.to_owned(), value.into());
        self
    }

    fn body(&self) -> serde_json::Value {
        let mut m = self.fields.clone();
        m.insert("action".into(), self.action.into());
        m.insert("ref".into(), self.reference.clone().into());
        m.insert("name".into(), self.name.clone().into());
        serde_json::Value::Object(m)
    }
}

/// What the thread sends the frame.
pub enum Msg {
    Feed(Result<Feed, String>, SystemTime),
    /// A write's answer: the person's name, the action, and the Desk's
    /// refusal in its own words if it refused.
    Wrote {
        name: String,
        action: &'static str,
        result: Result<(), String>,
    },
}

pub struct Client {
    pub rx: Receiver<Msg>,
    tx: Sender<Post>,
    stop: Arc<AtomicBool>,
    pub url: String,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Client {
    pub fn send(&self, post: Post) {
        if self.tx.send(post).is_err() {
            log::warn!("auryn ops: the desk thread is gone");
        }
    }

    /// Ask for the list again now.
    pub fn refresh(&self) {
        let _ = self.tx.send(Post {
            action: "",
            reference: String::new(),
            name: String::new(),
            fields: serde_json::Map::new(),
        });
    }

    pub fn try_recv(&self) -> Result<Msg, TryRecvError> {
        self.rx.try_recv()
    }
}

pub(super) fn read_key(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(k) if !k.trim().is_empty() => Ok(k.trim().to_owned()),
        Ok(_) => Err("the Desk key file is empty".into()),
        Err(_) => Err("no Desk key yet (docs/desk-hud-key.sh)".into()),
    }
}

/// The route's refusal in words: its `message`, or the status.
fn refusal(status: u16, body: &str) -> String {
    let msg = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_owned));
    match (status, msg) {
        (_, Some(m)) => m,
        (401, None) => "the site refused the Desk key".into(),
        (503, None) => "the Desk feed is switched off on the site".into(),
        (s, None) => format!("the Desk answered {s}"),
    }
}

pub fn spawn(url: String, key_file: PathBuf, journal: PathBuf, ctx: egui::Context) -> Client {
    let (tx_msg, rx) = channel();
    let (tx, rx_post) = channel::<Post>();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread_url = url.clone();
    let spawned = std::thread::Builder::new().name("auryn-ops-desk".into()).spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            let _ = tx_msg.send(Msg::Feed(Err("no runtime for the Desk".into()), SystemTime::now()));
            return;
        };
        let Ok(http) = reqwest::Client::builder().timeout(TIMEOUT).build() else {
            let _ = tx_msg.send(Msg::Feed(Err("no HTTP client for the Desk".into()), SystemTime::now()));
            return;
        };
        let get = |key: &str| -> Result<Feed, String> {
            rt.block_on(async {
                let r = http.get(&thread_url).bearer_auth(key).send().await.map_err(|e| e.to_string())?;
                let status = r.status().as_u16();
                let body = r.text().await.map_err(|e| e.to_string())?;
                if status != 200 {
                    return Err(refusal(status, &body));
                }
                Feed::parse(&body).map_err(|e| format!("the Desk's answer does not read: {e}"))
            })
        };
        let post = |key: &str, p: &Post| -> Result<(), String> {
            rt.block_on(async {
                let r = http
                    .post(&thread_url)
                    .bearer_auth(key)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(p.body().to_string())
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let status = r.status().as_u16();
                let body = r.text().await.map_err(|e| e.to_string())?;
                if status == 200 { Ok(()) } else { Err(refusal(status, &body)) }
            })
        };
        let mut next: Option<Post> = None;
        while !flag.load(Ordering::Relaxed) {
            let key = read_key(&key_file);
            if let Some(p) = next.take().filter(|p| !p.action.is_empty()) {
                let result = key.as_deref().map_err(|e| e.clone()).and_then(|k| post(k, &p));
                if result.is_ok() {
                    write_journal(&journal, p.action, &p.name, p.fields.get("text").and_then(|t| t.as_str()));
                }
                if tx_msg
                    .send(Msg::Wrote {
                        name: p.name.clone(),
                        action: p.action,
                        result,
                    })
                    .is_err()
                {
                    return;
                }
            }
            let feed = key.and_then(|k| get(&k));
            if tx_msg.send(Msg::Feed(feed, SystemTime::now())).is_err() {
                return;
            }
            ctx.request_repaint();
            // Sleep a minute, or until a click asks for a write or a read.
            match rx_post.recv_timeout(EVERY) {
                Ok(p) => next = Some(p),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("auryn ops: no desk thread: {e}");
    }
    Client { rx, tx, stop, url }
}

/// A line in the journal Auryn's end-of-day summary reads. Names only.
pub fn write_journal(path: &Path, kind: &str, name: &str, text: Option<&str>) {
    if let Some(dir) = path.parent()
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        log::warn!("auryn ops: no journal folder: {e}");
        return;
    }
    let mut line = serde_json::json!({
        "at": chrono_now(),
        "kind": kind,
        "name": name,
        "from": "overlay",
    });
    if let Some(t) = text.filter(|t| !t.is_empty()) {
        line["text"] = t.chars().take(300).collect::<String>().into();
    }
    let opened = std::fs::OpenOptions::new().create(true).append(true).open(path);
    match opened {
        Ok(mut f) => {
            if let Err(e) = writeln!(f, "{line}") {
                log::warn!("auryn ops: journal not written: {e}");
            }
        }
        Err(e) => log::warn!("auryn ops: journal not opened: {e}"),
    }
}

/// Now as `2026-12-11T18:42:07+00:00`, the shape desk.py writes.
fn chrono_now() -> String {
    let secs = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil from days (Howard Hinnant's algorithm), so no date crate is needed.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"{"ok":true,"asOf":"2026-12-11T12:00:00Z","reachedGame":true,"me":"ada.lantern",
      "today":[
        {"ref":"p4","name":"Mira Quill","stage":"interested","stageLabel":"Interested prospect","nextAction":"Show the farms",
         "nextActionOn":"2026-12-09","owner":"ada.lantern","mine":true,"waitingDays":2,"ticket":null,"atRisk":false,
         "reasons":[{"code":"overdue","text":"Next step 2 days overdue"}],"blocked":true,"here":true,"isNew":false,
         "joined":null,"missed":null,"rev":3,"avatarKey":"A0000004-bbbb-4ccc-8ddd-000000000004","slAge":null,"lastTouchAt":null,"rot":"fresh"},
        {"ref":"p7","name":"Juno Reed","stage":"registered","stageLabel":"Registered","reasons":[{"code":"untouched_14","text":"Untouched 16 days"}],
         "waitingDays":16,"rev":1},
        {"ref":"p8","name":"Lark Bell","stageLabel":"Registered","reasons":[{"code":"new","text":"New since yesterday"}]}
      ],
      "people":[{"ref":"p9","name":"Tilda Reed","stageLabel":"Active colonist","nextAction":"first craft","avatarKey":"a0000009-bbbb-4ccc-8ddd-000000000009"}],
      "events":[],"counts":{"today":3,"blocked":1,"here":1,"mine":1,"unassigned":1}}"#;

    #[test]
    fn the_route_s_answer_reads_and_unknown_fields_pass() {
        let f = Feed::parse(FEED).unwrap();
        assert_eq!(f.today.len(), 3);
        assert_eq!(f.today[0].reference, "p4");
        assert_eq!(f.counts.blocked, 1);
        assert!(f.today[0].blocked && f.today[0].here);
    }

    #[test]
    fn pills_follow_the_reasons() {
        let f = Feed::parse(FEED).unwrap();
        assert_eq!(pill(&f.today[0]), Pill::Overdue);
        assert_eq!(pill(&f.today[1]), Pill::Quiet(16));
        assert_eq!(pill(&f.today[2]), Pill::New);
    }

    #[test]
    fn the_sub_line_says_why_then_next() {
        let f = Feed::parse(FEED).unwrap();
        assert_eq!(sub_line(&f.today[0]), "Next step 2 days overdue · next: Show the farms");
        assert_eq!(sub_line(&f.today[1]), "Untouched 16 days");
    }

    #[test]
    fn a_draft_request_names_and_never_keys() {
        let f = Feed::parse(FEED).unwrap();
        let i = &f.today[0];
        let s = draft_request(&i.name, &i.stage_label, &i.reasons[0].text, i.next_action.as_deref());
        assert_eq!(
            s,
            "Draft an IM for Mira Quill (Interested prospect; Next step 2 days overdue; next: Show the farms). I'll send it myself."
        );
        assert!(!s.contains("bbbb"));
    }

    #[test]
    fn a_post_carries_its_action_ref_and_fields() {
        let f = Feed::parse(FEED).unwrap();
        let b = Post::new("snooze", &f.today[1]).with("until", "2026-12-14").body();
        assert_eq!(b["action"], "snooze");
        assert_eq!(b["ref"], "p7");
        assert_eq!(b["until"], "2026-12-14");
        assert!(b.get("avatarKey").is_none());
    }

    #[test]
    fn a_refusal_is_the_desk_s_own_words() {
        assert_eq!(
            refusal(403, r#"{"ok":false,"message":"That avatar cannot open the Welcome Desk."}"#),
            "That avatar cannot open the Welcome Desk."
        );
        assert_eq!(refusal(401, "{}"), "the site refused the Desk key");
        assert_eq!(refusal(503, ""), "the Desk feed is switched off on the site");
    }

    #[test]
    fn the_journal_is_one_json_line_per_act_with_no_key() {
        let dir = std::env::temp_dir().join(format!("auryn-desk-journal-{}", std::process::id()));
        let path = dir.join("desk").join("journal.jsonl");
        write_journal(&path, "done", "Mira Quill", None);
        write_journal(&path, "met", "Juno Reed", Some("nearby"));
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["kind"], "done");
        assert_eq!(lines[1]["name"], "Juno Reed");
        assert!(lines[0]["at"].as_str().unwrap().ends_with("+00:00") && lines[0]["at"].as_str().unwrap().len() == 25);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_radar_finds_people_by_key_in_any_case() {
        let f = Feed::parse(FEED).unwrap();
        let m = f.by_key("a0000004-BBBB-4ccc-8ddd-000000000004").unwrap();
        assert_eq!((m.name.as_str(), m.why.as_str()), ("Mira Quill", "Next step 2 days overdue"));
        let t = f.by_key("a0000009-bbbb-4ccc-8ddd-000000000009").unwrap();
        assert_eq!(
            (t.name.as_str(), t.stage_label.as_str(), t.next.as_deref()),
            ("Tilda Reed", "Active colonist", Some("first craft"))
        );
        assert!(f.by_key("ffffffff-bbbb-4ccc-8ddd-000000000009").is_none());
    }

    #[test]
    fn a_neighbour_is_one_toast_in_twelve_hours_and_only_inside_the_radius() {
        let f = Feed::parse(FEED).unwrap();
        let mut g = Greeter::default();
        let near = vec![
            ("a0000009-bbbb-4ccc-8ddd-000000000009".to_owned(), 12.0),
            ("a0000004-bbbb-4ccc-8ddd-000000000004".to_owned(), 4.0),
            ("ffffffff-bbbb-4ccc-8ddd-000000000001".to_owned(), 2.0),
        ];
        let first = g.near(&f, &near, 25.0, 1000.0);
        let names: Vec<_> = first.iter().map(|x| x.who.name.as_str()).collect();
        assert_eq!(names, ["Mira Quill", "Tilda Reed"]);
        assert!(g.near(&f, &near, 25.0, 1000.0 + Greeter::AGAIN - 1.0).is_empty());
        assert_eq!(g.near(&f, &near, 25.0, 1000.0 + Greeter::AGAIN).len(), 2);
        let mut g = Greeter::default();
        assert_eq!(g.near(&f, &near, 10.0, 0.0).len(), 1);
    }

    #[test]
    fn coming_online_toasts_after_the_first_feed_and_not_after_the_radar() {
        let mut f = Feed::parse(FEED).unwrap();
        let mut g = Greeter::default();
        assert!(g.arrived(&f, 0.0).is_empty(), "the first feed only learns");
        f.people[0].here = true;
        f.today[1].here = true;
        let came: Vec<_> = g.arrived(&f, 60.0).into_iter().map(|x| x.who.name).collect();
        assert_eq!(came, ["Juno Reed", "Tilda Reed"]);
        assert!(g.arrived(&f, 120.0).is_empty(), "still here is not news");
        // Met on the radar, then online on the next feed: one toast.
        let mut g = Greeter::default();
        let mut f = Feed::parse(FEED).unwrap();
        g.arrived(&f, 0.0);
        g.near(&f, &[("a0000009-bbbb-4ccc-8ddd-000000000009".to_owned(), 3.0)], 25.0, 10.0);
        f.people[0].here = true;
        assert!(g.arrived(&f, 70.0).is_empty());
    }

    #[test]
    fn a_hello_says_where_and_never_keys() {
        let f = Feed::parse(FEED).unwrap();
        let m = f.by_key("a0000004-bbbb-4ccc-8ddd-000000000004").unwrap();
        let s = m.hello_request(Some(6.4));
        assert_eq!(
            s,
            "Draft a hello for Mira Quill (Interested prospect; is 6 m from me right now; Next step 2 days overdue; next: Show the farms). I'll send it myself."
        );
        assert!(!s.contains("bbbb"));
        let t = f.by_key("a0000009-bbbb-4ccc-8ddd-000000000009").unwrap();
        assert!(
            t.hello_request(None)
                .contains("(Active colonist; just came online; next: first craft)")
        );
    }
}
