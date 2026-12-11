//! The SUPPORT tab's side of the site (concept B, 11 Dec 2026): the open
//! tickets from `/api/ops/support` (SLColonies-Web #1968), on the Desk HUD's
//! key, sorted into New / Ours / Theirs with the 24-hour promise, one
//! ticket's conversation, and the acts the Desk's support tab has: claim,
//! reply, close, close quietly.
//!
//! NOTHING IS SENT UNTIL SAMUEL PRESSES SEND. Auryn writes a draft for a
//! ticket to `<brain>/support-drafts/<number>.md`; the reply box starts from
//! it, Samuel edits it, and only Send posts. Discard deletes the file.
//!
//! No avatar keys are drawn: `avatar_key` is kept for the Profile, IM and
//! Teleport buttons, as the Desk feed's is.

use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::{Duration, SystemTime};

const EVERY: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Queue {
    #[default]
    New,
    Ours,
    Theirs,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Row {
    pub number: u32,
    pub subject: Option<String>,
    pub player: String,
    pub avatar_key: Option<String>,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub opened_at: String,
    pub queue: Queue,
    pub claimed_by: Option<String>,
    pub due_at: Option<String>,
    pub last_at: String,
    pub last_from: String,
    pub preview: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Message {
    pub id: u64,
    pub from: String,
    pub name: Option<String>,
    pub mine: bool,
    pub body: String,
    pub at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Thread {
    #[serde(flatten)]
    pub row: Row,
    pub status: String,
    pub messages: Vec<Message>,
}

#[derive(Deserialize)]
struct QueueAnswer {
    tickets: Vec<Row>,
}

#[derive(Deserialize)]
struct ThreadAnswer {
    ticket: Thread,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ActAnswer {
    ticket: Option<Thread>,
    problem: Option<String>,
}

/// The promise, in words and how urgent: "due in 5 h", "2 h overdue", or
/// None when the last word was a mentor's.
pub fn promise(due_at: Option<&str>, now_secs: f64) -> Option<(String, bool)> {
    let due = chrono::DateTime::parse_from_rfc3339(due_at?).ok()?.timestamp();
    let left = due - now_secs as i64;
    let hours = |s: i64| (s.abs() + 1800) / 3600;
    Some(if left >= 3600 {
        (
            aurora_i18n::tr!("ops-support-due-in", hours = hours(left).to_string()).to_owned(),
            left < 4 * 3600,
        )
    } else if left >= 0 {
        (aurora_i18n::tr!("ops-support-due-soon").to_owned(), true)
    } else {
        (
            aurora_i18n::tr!("ops-support-overdue", hours = hours(left).max(1).to_string()).to_owned(),
            true,
        )
    })
}

/// Where Auryn leaves a draft for a ticket.
pub fn draft_path(brain: &Path, number: u32) -> PathBuf {
    brain.join("support-drafts").join(format!("{number}.md"))
}

pub fn read_draft(brain: &Path, number: u32) -> Option<String> {
    std::fs::read_to_string(draft_path(brain, number))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub fn discard_draft(brain: &Path, number: u32) {
    let _ = std::fs::remove_file(draft_path(brain, number));
}

/// The support route beside the Desk's: same site, same key.
pub fn url_from_desk(desk_url: &str) -> String {
    match desk_url.trim().split_once("/api/") {
        Some((site, _)) => format!("{site}/api/ops/support"),
        None => format!("{}/api/ops/support", desk_url.trim().trim_end_matches('/')),
    }
}

pub enum Cmd {
    Refresh,
    Open(u32),
    Act {
        action: &'static str,
        number: u32,
        body: Option<String>,
    },
}

pub enum Msg {
    Queue(Result<Vec<Row>, String>, SystemTime),
    Thread(Result<Thread, String>),
    /// An act's answer: what was done, and the ticket as it now is, or the
    /// site's refusal in its own words. `problem` is a reply that was saved
    /// but could not be relayed in-world.
    Did {
        action: &'static str,
        number: u32,
        result: Result<(Option<Thread>, Option<String>), String>,
    },
}

pub struct Client {
    rx: Receiver<Msg>,
    tx: Sender<Cmd>,
    stop: Arc<AtomicBool>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Refresh);
    }
}

impl Client {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
    pub fn try_recv(&self) -> Result<Msg, TryRecvError> {
        self.rx.try_recv()
    }
}

fn refusal(status: u16, body: &str) -> String {
    let msg = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_owned));
    match (status, msg) {
        (_, Some(m)) => m,
        (401, None) => "the site refused the Desk key".into(),
        (s, None) => format!("support answered {s}"),
    }
}

pub fn spawn(url: String, key_file: PathBuf, ctx: egui::Context) -> Client {
    let (tx_msg, rx) = channel();
    let (tx, rx_cmd) = channel::<Cmd>();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let spawned = std::thread::Builder::new().name("auryn-ops-support".into()).spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return;
        };
        let Ok(http) = reqwest::Client::builder().timeout(TIMEOUT).build() else {
            return;
        };
        let call = |key: &str, query: &str, post: Option<serde_json::Value>| -> Result<String, String> {
            rt.block_on(async {
                let r = match post {
                    Some(b) => http
                        .post(&url)
                        .bearer_auth(key)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .body(b.to_string()),
                    None => http.get(format!("{url}{query}")).bearer_auth(key),
                }
                .send()
                .await
                .map_err(|e| e.to_string())?;
                let status = r.status().as_u16();
                let body = r.text().await.map_err(|e| e.to_string())?;
                if status == 200 { Ok(body) } else { Err(refusal(status, &body)) }
            })
        };
        let read = |s: String| -> Result<serde_json::Value, String> { serde_json::from_str(&s).map_err(|e| e.to_string()) };
        let mut next = Some(Cmd::Refresh);
        while !flag.load(Ordering::Relaxed) {
            let key = super::desk::read_key(&key_file);
            let msg = match next.take().unwrap_or(Cmd::Refresh) {
                Cmd::Refresh => None,
                Cmd::Open(n) => Some(Msg::Thread(
                    key.clone()
                        .and_then(|k| call(&k, &format!("?number={n}"), None))
                        .and_then(|b| serde_json::from_str::<ThreadAnswer>(&b).map_err(|e| e.to_string()))
                        .map(|a| a.ticket),
                )),
                Cmd::Act { action, number, body } => {
                    let mut req = serde_json::json!({ "action": action, "number": number });
                    if let Some(b) = body {
                        req["body"] = b.into();
                    }
                    let result = key
                        .clone()
                        .and_then(|k| call(&k, "", Some(req)))
                        .and_then(read)
                        .and_then(|v| serde_json::from_value::<ActAnswer>(v).map_err(|e| e.to_string()))
                        .map(|a| (a.ticket, a.problem));
                    Some(Msg::Did { action, number, result })
                }
            };
            if let Some(m) = msg
                && tx_msg.send(m).is_err()
            {
                return;
            }
            let queue = key
                .and_then(|k| call(&k, "", None))
                .and_then(|b| serde_json::from_str::<QueueAnswer>(&b).map_err(|e| e.to_string()))
                .map(|a| a.tickets);
            if tx_msg.send(Msg::Queue(queue, SystemTime::now())).is_err() {
                return;
            }
            ctx.request_repaint();
            match rx_cmd.recv_timeout(EVERY) {
                Ok(c) => next = Some(c),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("auryn ops: no support thread: {e}");
    }
    Client { rx, tx, stop }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_route_s_answers_read() {
        let q: QueueAnswer = serde_json::from_str(
            r#"{"ok":true,"tickets":[{"number":7,"subject":null,"player":"Dell Player","avatarKey":"k","ref":"p3",
            "openedAt":"2026-12-11T10:00:00Z","queue":"ours","claimedBy":null,"dueAt":"2026-12-12T10:00:00Z",
            "lastAt":"2026-12-11T10:00:00Z","lastFrom":"player","preview":"My crate","extra":1}]}"#,
        )
        .unwrap();
        assert_eq!((q.tickets[0].number, q.tickets[0].queue), (7, Queue::Ours));
        let t: ThreadAnswer = serde_json::from_str(
            r#"{"ok":true,"ticket":{"number":7,"player":"Dell Player","queue":"new","status":"open",
            "messages":[{"id":1,"from":"player","name":"Dell Player","mine":false,"body":"hi","at":"x"}]}}"#,
        )
        .unwrap();
        assert_eq!((t.ticket.row.number, t.ticket.messages.len()), (7, 1));
    }

    #[test]
    fn the_promise_reads_in_hours() {
        let due = "2026-12-11T12:00:00Z";
        let at = chrono::DateTime::parse_from_rfc3339(due).unwrap().timestamp();
        assert_eq!(promise(Some(due), (at - 5 * 3600) as f64), Some(("due in 5 h".into(), false)));
        assert_eq!(promise(Some(due), (at - 2 * 3600) as f64).map(|p| p.1), Some(true));
        assert_eq!(promise(Some(due), (at + 2 * 3600) as f64), Some(("2 h overdue".into(), true)));
        assert_eq!(promise(None, at as f64), None);
    }

    #[test]
    fn drafts_and_the_url() {
        let brain = std::env::temp_dir().join(format!("auryn-support-test-{}", std::process::id()));
        std::fs::create_dir_all(brain.join("support-drafts")).unwrap();
        std::fs::write(draft_path(&brain, 7), "  Try again now.\n").unwrap();
        assert_eq!(read_draft(&brain, 7).as_deref(), Some("Try again now."));
        discard_draft(&brain, 7);
        assert_eq!(read_draft(&brain, 7), None);
        assert_eq!(url_from_desk("https://site.test/api/desk/hud"), "https://site.test/api/ops/support");
    }
}
