//! Local-only, in-memory two-way chat between the human operator at Aurora
//! Viewer and MCP-connected AI agents.
//!
//! Messages stored here never cross the grid network and are strictly separated
//! from untrusted in-world text (`comms_read_history`, IMs, notecards, LSL).
//! Only the local viewer UI can call [`HumanChat::post_from_human`]; MCP tool
//! handlers can only read human messages or call [`HumanChat::post_from_agent`].

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Maximum number of local operator/agent chat messages retained in memory.
pub const MAX_HUMAN_CHAT_MESSAGES: usize = 100;
/// Maximum UTF-8 byte length of a single local operator or agent message.
pub const MAX_HUMAN_CHAT_MESSAGE_BYTES: usize = 2048;
/// Pictures one Agent Chat message may carry.
pub const MAX_HUMAN_CHAT_IMAGES: usize = 4;
/// The largest picture file Agent Chat shows.
pub const MAX_HUMAN_CHAT_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

/// Checks the pictures of an agent's Agent Chat message: at most
/// [`MAX_HUMAN_CHAT_IMAGES`], each an absolute path to an existing PNG or
/// JPEG file of at most [`MAX_HUMAN_CHAT_IMAGE_BYTES`]. Returns the
/// canonical paths. The viewer only shows them to the person at this PC,
/// so they are not limited to the asset roots of `asset_upload`.
pub fn validate_chat_images(paths: &[String]) -> Result<Vec<String>, String> {
    if paths.len() > MAX_HUMAN_CHAT_IMAGES {
        return Err(format!(
            "image_path takes at most {MAX_HUMAN_CHAT_IMAGES} pictures ({} given)",
            paths.len()
        ));
    }
    let mut out = Vec::with_capacity(paths.len());
    for raw in paths {
        let path = std::path::Path::new(raw.trim());
        if !path.is_absolute() {
            return Err(format!("image_path '{raw}' must be an absolute path"));
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
            return Err(format!("image_path '{raw}' must be a .png, .jpg or .jpeg file"));
        }
        let canonical = path.canonicalize().map_err(|e| format!("image_path '{raw}': {e}"))?;
        let meta = std::fs::metadata(&canonical).map_err(|e| format!("image_path '{raw}': {e}"))?;
        if !meta.is_file() {
            return Err(format!("image_path '{raw}' is not a file"));
        }
        if meta.len() > MAX_HUMAN_CHAT_IMAGE_BYTES {
            return Err(format!(
                "image_path '{raw}' is {} bytes, past the {MAX_HUMAN_CHAT_IMAGE_BYTES}-byte limit",
                meta.len()
            ));
        }
        out.push(canonical.to_string_lossy().into_owned());
    }
    Ok(out)
}
/// Maximum number of per-session unread cursors retained before idle eviction.
const MAX_TRACKED_SESSIONS: usize = 256;
const SESSION_IDLE_TTL: Duration = Duration::from_secs(7200);
const MAX_OWNER_BYTES: usize = 64;
const MAX_PREVIEW_CHARS: usize = 140;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatAuthor {
    Human,
    Agent { owner: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanChatMessage {
    pub id: u64,
    pub timestamp_ms: u64,
    pub author: ChatAuthor,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_agent: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expecting_reply: bool,
    /// Local pictures an agent shows with its message (`image_path` of
    /// `human_reply` / `human_ask`): absolute paths, checked by
    /// [`validate_chat_images`]. Shown under the text in Agent Chat; never
    /// sent anywhere, like the text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

impl HumanChatMessage {
    pub fn is_human(&self) -> bool {
        matches!(self.author, ChatAuthor::Human)
    }

    pub fn to_json(&self) -> Value {
        let mut obj = json!({
            "id": self.id,
            "timestamp_ms": self.timestamp_ms,
            "author": self.author,
            "text": self.text,
        });
        if let Some(target) = &self.target_agent {
            obj["target_agent"] = json!(target);
        }
        if self.expecting_reply {
            obj["expecting_reply"] = json!(true);
        }
        if !self.images.is_empty() {
            obj["images"] = json!(self.images);
        }
        if self.is_human() {
            obj["trust"] = json!("trusted_human_operator");
        }
        obj
    }
}

/// Read-only snapshot rendered by `ui/agent_control.rs`.
#[derive(Debug, Clone)]
pub struct HumanChatSnapshot {
    pub messages: Vec<HumanChatMessage>,
    pub unread_for_human: usize,
    pub awaiting_reply: bool,
    pub awaiting_owner: Option<String>,
    pub known_agents: Vec<String>,
}

/// Lightweight unread summary piggybacked onto MCP tool responses (`_human_inbox`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadInboxSummary {
    pub unread_count: usize,
    pub latest_id: u64,
    pub latest_preview: String,
}

#[derive(Debug, Clone)]
struct SessionCursor {
    last_read_human_id: u64,
    last_seen: Instant,
}

#[derive(Debug, Default)]
struct HumanChatInner {
    next_id: u64,
    latest_human_id: u64,
    messages: VecDeque<HumanChatMessage>,
    sessions: HashMap<String, SessionCursor>,
    awaiting_owners: Vec<String>,
}

/// Bounded, thread-safe local chat store shared between `McpServerHandle`
/// (viewer UI) and `McpRouter` (MCP tools).
#[derive(Default)]
pub struct HumanChat {
    inner: Mutex<HumanChatInner>,
    has_messages: AtomicBool,
    unread_for_human: AtomicUsize,
    awaiting_reply_count: AtomicUsize,
    latest_human_id: AtomicU64,
}

/// RAII guard that tracks an active `human_ask` wait and clears the UI
/// "waiting for reply" indicator even if the request is cancelled or times out.
pub struct WaitingReplyGuard<'a> {
    chat: &'a HumanChat,
    owner: Option<String>,
}

impl Drop for WaitingReplyGuard<'_> {
    fn drop(&mut self) {
        self.chat.awaiting_reply_count.fetch_sub(1, Ordering::AcqRel);
        if let Some(owner) = self.owner.take() {
            let mut inner = self.chat.inner.lock();
            if let Some(pos) = inner.awaiting_owners.iter().rposition(|o| o == &owner) {
                inner.awaiting_owners.remove(pos);
            }
        }
    }
}

impl HumanChat {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lock-free check: true when at least one message is in the local transcript.
    pub fn has_messages(&self) -> bool {
        self.has_messages.load(Ordering::Relaxed)
    }

    /// Lock-free count of agent messages not yet viewed by the human operator.
    pub fn unread_for_human(&self) -> usize {
        self.unread_for_human.load(Ordering::Relaxed)
    }

    /// Lock-free check: true while at least one MCP agent is blocked in `human_ask`.
    pub fn is_awaiting_reply(&self) -> bool {
        self.awaiting_reply_count.load(Ordering::Acquire) > 0
    }

    /// Lock-free check: true when the viewer should draw attention to the chat panel.
    pub fn has_ui_attention(&self) -> bool {
        self.unread_for_human() > 0 || self.is_awaiting_reply()
    }

    /// Lock-free latest human message ID (`0` if none sent yet).
    pub fn latest_human_id(&self) -> u64 {
        self.latest_human_id.load(Ordering::Acquire)
    }

    /// Latest message ID of any author (`0` if empty).
    pub fn latest_id(&self) -> u64 {
        self.inner.lock().next_id
    }

    /// Post a trusted message from the local human operator at the Aurora Viewer keyboard.
    ///
    /// Must only be invoked by the local viewer UI — never from an MCP tool handler.
    pub fn post_from_human(&self, text: &str, target_agent: Option<String>) -> Result<HumanChatMessage, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("message cannot be empty".into());
        }
        if trimmed.len() > MAX_HUMAN_CHAT_MESSAGE_BYTES {
            return Err(format!(
                "message exceeds {MAX_HUMAN_CHAT_MESSAGE_BYTES}-byte limit ({} bytes)",
                trimmed.len()
            ));
        }
        let target = target_agent
            .map(|s| truncate_utf8(s.trim(), MAX_OWNER_BYTES))
            .filter(|s| !s.is_empty());

        let mut inner = self.inner.lock();
        inner.next_id += 1;
        let id = inner.next_id;
        inner.latest_human_id = id;
        let msg = HumanChatMessage {
            id,
            timestamp_ms: now_ms(),
            author: ChatAuthor::Human,
            target_agent: target,
            text: trimmed.to_owned(),
            expecting_reply: false,
            images: Vec::new(),
        };
        push_bounded(&mut inner.messages, msg.clone());
        drop(inner);

        self.has_messages.store(true, Ordering::Release);
        self.latest_human_id.store(id, Ordering::Release);
        self.unread_for_human.store(0, Ordering::Release);
        Ok(msg)
    }

    /// Post a message or question from an MCP-connected agent to the viewer UI.
    pub fn post_from_agent(&self, owner: &str, text: &str, expecting_reply: bool) -> Result<HumanChatMessage, String> {
        self.post_from_agent_with_images(owner, text, expecting_reply, Vec::new())
    }

    /// [`Self::post_from_agent`] with pictures, already checked by
    /// [`validate_chat_images`].
    pub fn post_from_agent_with_images(
        &self,
        owner: &str,
        text: &str,
        expecting_reply: bool,
        images: Vec<String>,
    ) -> Result<HumanChatMessage, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("message cannot be empty".into());
        }
        if trimmed.len() > MAX_HUMAN_CHAT_MESSAGE_BYTES {
            return Err(format!(
                "message exceeds {MAX_HUMAN_CHAT_MESSAGE_BYTES}-byte limit ({} bytes)",
                trimmed.len()
            ));
        }
        let clean_owner = {
            let t = truncate_utf8(owner.trim(), MAX_OWNER_BYTES);
            if t.is_empty() { "agent".to_owned() } else { t }
        };

        let mut inner = self.inner.lock();
        inner.next_id += 1;
        let id = inner.next_id;
        let msg = HumanChatMessage {
            id,
            timestamp_ms: now_ms(),
            author: ChatAuthor::Agent { owner: clean_owner },
            target_agent: None,
            text: trimmed.to_owned(),
            expecting_reply,
            images,
        };
        push_bounded(&mut inner.messages, msg.clone());
        drop(inner);

        self.has_messages.store(true, Ordering::Release);
        self.unread_for_human.fetch_add(1, Ordering::AcqRel);
        Ok(msg)
    }

    /// Mark an agent as actively awaiting a reply from the human operator (`human_ask`).
    pub fn begin_waiting_for_human(&self, owner: Option<String>) -> WaitingReplyGuard<'_> {
        let clean = owner.map(|o| truncate_utf8(o.trim(), MAX_OWNER_BYTES)).filter(|o| !o.is_empty());
        if let Some(o) = &clean {
            let mut inner = self.inner.lock();
            inner.awaiting_owners.push(o.clone());
        }
        self.awaiting_reply_count.fetch_add(1, Ordering::AcqRel);
        WaitingReplyGuard { chat: self, owner: clean }
    }

    /// Mark all current agent replies as seen by the human operator.
    pub fn mark_seen_by_human(&self) {
        self.unread_for_human.store(0, Ordering::Release);
    }

    /// Clear the local transcript while keeping message IDs monotonic.
    pub fn clear(&self) {
        let mut inner = self.inner.lock();
        inner.messages.clear();
        drop(inner);
        self.has_messages.store(false, Ordering::Release);
        self.unread_for_human.store(0, Ordering::Release);
    }

    /// Snapshot the transcript and indicators for the Aurora Viewer UI.
    pub fn snapshot_for_ui(&self) -> HumanChatSnapshot {
        let inner = self.inner.lock();
        let mut known_agents = Vec::new();
        for owner in &inner.awaiting_owners {
            push_unique_owner(&mut known_agents, owner);
        }
        for msg in &inner.messages {
            if let ChatAuthor::Agent { owner } = &msg.author {
                push_unique_owner(&mut known_agents, owner);
            }
        }
        HumanChatSnapshot {
            messages: inner.messages.iter().cloned().collect(),
            unread_for_human: self.unread_for_human.load(Ordering::Acquire),
            awaiting_reply: self.awaiting_reply_count.load(Ordering::Acquire) > 0,
            awaiting_owner: inner.awaiting_owners.last().cloned(),
            known_agents,
        }
    }

    /// Read messages from the human operator for `session_id`.
    ///
    /// Returns `(human_messages, optional_full_history, used_since_id, latest_human_id)`.
    pub fn read_for_session(
        &self,
        session_id: &str,
        since_id: Option<u64>,
        limit: usize,
        mark_read: bool,
        include_history: bool,
    ) -> (Vec<HumanChatMessage>, Option<Vec<HumanChatMessage>>, u64, u64) {
        let cap = limit.clamp(1, MAX_HUMAN_CHAT_MESSAGES);
        let now = Instant::now();
        let mut inner = self.inner.lock();
        prune_sessions(&mut inner.sessions, now);

        let prev_cursor = inner.sessions.get(session_id).map_or(0, |s| s.last_read_human_id);
        let used_since = since_id.unwrap_or(prev_cursor);

        let mut human_msgs: Vec<HumanChatMessage> = inner
            .messages
            .iter()
            .filter(|m| m.is_human() && m.id > used_since)
            .cloned()
            .collect();
        if human_msgs.len() > cap {
            let drop_n = human_msgs.len() - cap;
            human_msgs.drain(..drop_n);
        }

        let history = if include_history {
            let total = inner.messages.len();
            let start = total.saturating_sub(cap);
            Some(inner.messages.iter().skip(start).cloned().collect())
        } else {
            None
        };

        let latest_human = inner.latest_human_id;
        if mark_read {
            let advance_to = human_msgs.last().map_or(latest_human, |m| m.id).max(prev_cursor);
            let entry = inner.sessions.entry(session_id.to_owned()).or_insert(SessionCursor {
                last_read_human_id: 0,
                last_seen: now,
            });
            entry.last_read_human_id = entry.last_read_human_id.max(advance_to);
            entry.last_seen = now;
        }

        (human_msgs, history, used_since, latest_human)
    }

    /// Advance `session_id`'s human-message read cursor through `msg_id` (used when
    /// a reply was already delivered via `human_ask`).
    pub fn mark_session_read_through(&self, session_id: &str, msg_id: u64) {
        let now = Instant::now();
        let mut inner = self.inner.lock();
        prune_sessions(&mut inner.sessions, now);
        let entry = inner.sessions.entry(session_id.to_owned()).or_insert(SessionCursor {
            last_read_human_id: 0,
            last_seen: now,
        });
        entry.last_read_human_id = entry.last_read_human_id.max(msg_id);
        entry.last_seen = now;
    }

    /// Fast-path unread check for piggybacking `_human_inbox` notices on tool calls.
    ///
    /// Lock-free when no human message has ever been sent in this viewer session.
    pub fn unread_inbox_summary(&self, session_id: &str) -> Option<UnreadInboxSummary> {
        let latest = self.latest_human_id.load(Ordering::Acquire);
        if latest == 0 {
            return None;
        }
        let inner = self.inner.lock();
        let cursor = inner.sessions.get(session_id).map_or(0, |s| s.last_read_human_id);
        if cursor >= inner.latest_human_id {
            return None;
        }
        let mut count = 0usize;
        let mut latest_msg: Option<&HumanChatMessage> = None;
        for m in &inner.messages {
            if m.is_human() && m.id > cursor {
                count += 1;
                latest_msg = Some(m);
            }
        }
        let msg = latest_msg?;
        Some(UnreadInboxSummary {
            unread_count: count,
            latest_id: msg.id,
            latest_preview: preview_text(&msg.text, MAX_PREVIEW_CHARS),
        })
    }
}

fn push_unique_owner(owners: &mut Vec<String>, owner: &str) {
    if !owner.is_empty() && !owners.iter().any(|existing| existing == owner) {
        owners.push(owner.to_owned());
    }
}

fn push_bounded(buf: &mut VecDeque<HumanChatMessage>, msg: HumanChatMessage) {
    while buf.len() >= MAX_HUMAN_CHAT_MESSAGES {
        buf.pop_front();
    }
    buf.push_back(msg);
}

fn prune_sessions(sessions: &mut HashMap<String, SessionCursor>, now: Instant) {
    if sessions.len() < MAX_TRACKED_SESSIONS {
        return;
    }
    sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_IDLE_TTL);
    while sessions.len() >= MAX_TRACKED_SESSIONS {
        let Some(oldest_key) = sessions.iter().min_by_key(|(_, s)| s.last_seen).map(|(k, _)| k.clone()) else {
            break;
        };
        sessions.remove(&oldest_key);
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

fn preview_text(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    for _ in 0..max_chars {
        let Some(ch) = chars.next() else {
            return out;
        };
        out.push(if ch == '\n' || ch == '\r' { ' ' } else { ch });
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_messages_carry_checked_images_and_read_them_back() {
        let dir = std::env::temp_dir().join(format!("aurora-chat-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("shot.png");
        std::fs::write(&png, b"not decoded here").unwrap();
        let png = png.to_string_lossy().into_owned();
        let ok = validate_chat_images(std::slice::from_ref(&png)).unwrap();
        assert_eq!(ok.len(), 1);
        assert!(validate_chat_images(&["relative.png".into()]).is_err());
        assert!(validate_chat_images(&[dir.join("shot.txt").to_string_lossy().into_owned()]).is_err());
        assert!(validate_chat_images(&[dir.join("missing.png").to_string_lossy().into_owned()]).is_err());
        assert!(validate_chat_images(&vec![png.clone(); MAX_HUMAN_CHAT_IMAGES + 1]).is_err());

        let chat = HumanChat::new();
        let msg = chat
            .post_from_agent_with_images("builder", "The roof, from the east.", false, ok.clone())
            .unwrap();
        assert_eq!(msg.images, ok);
        assert_eq!(msg.to_json()["images"], json!(ok));
        let shown = chat.snapshot_for_ui();
        assert_eq!(shown.messages.last().unwrap().images, ok);
        // a message without pictures lists none
        let plain = chat.post_from_agent("builder", "Done.", false).unwrap();
        assert!(plain.to_json().get("images").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ring_buffer_evicts_oldest_and_enforces_size_limit() {
        let chat = HumanChat::new();
        assert!(!chat.has_messages());
        assert_eq!(chat.unread_inbox_summary("s1"), None);

        assert!(chat.post_from_human("   ", None).is_err());
        let oversized = "a".repeat(MAX_HUMAN_CHAT_MESSAGE_BYTES + 1);
        assert!(chat.post_from_human(&oversized, None).is_err());

        for i in 1..=(MAX_HUMAN_CHAT_MESSAGES + 15) {
            chat.post_from_human(&format!("msg {i}"), None).unwrap();
        }
        assert!(chat.has_messages());
        let snap = chat.snapshot_for_ui();
        assert_eq!(snap.messages.len(), MAX_HUMAN_CHAT_MESSAGES);
        assert_eq!(snap.messages.first().unwrap().text, "msg 16");
        assert_eq!(snap.messages.last().unwrap().text, format!("msg {}", MAX_HUMAN_CHAT_MESSAGES + 15));
    }

    #[test]
    fn per_session_unread_cursors_are_independent() {
        let chat = HumanChat::new();
        let m1 = chat.post_from_human("turn left", None).unwrap();
        let m2 = chat.post_from_human("stop by the door", None).unwrap();

        let sum_a = chat.unread_inbox_summary("agent-a").expect("unread for A");
        assert_eq!(sum_a.unread_count, 2);
        assert_eq!(sum_a.latest_id, m2.id);
        assert_eq!(sum_a.latest_preview, "stop by the door");

        // Agent A reads and marks read
        let (msgs_a, _, _, _) = chat.read_for_session("agent-a", None, 20, true, false);
        assert_eq!(msgs_a.len(), 2);
        assert_eq!(msgs_a[0].id, m1.id);
        assert_eq!(chat.unread_inbox_summary("agent-a"), None);

        // Agent B still sees both unread
        let sum_b = chat.unread_inbox_summary("agent-b").expect("unread for B");
        assert_eq!(sum_b.unread_count, 2);

        // Agent reply increments human unread, not agent inbox
        chat.post_from_agent("agent-a", "On it!", false).unwrap();
        assert_eq!(chat.unread_for_human(), 1);
        assert_eq!(chat.unread_inbox_summary("agent-a"), None);

        chat.mark_seen_by_human();
        assert_eq!(chat.unread_for_human(), 0);
    }

    #[test]
    fn waiting_reply_guard_clears_on_drop() {
        let chat = HumanChat::new();
        assert!(!chat.is_awaiting_reply());
        {
            let _guard = chat.begin_waiting_for_human(Some("builder".into()));
            assert!(chat.is_awaiting_reply());
            assert!(chat.has_ui_attention());
            let snap = chat.snapshot_for_ui();
            assert!(snap.awaiting_reply);
            assert_eq!(snap.awaiting_owner.as_deref(), Some("builder"));
        }
        assert!(!chat.is_awaiting_reply());
        assert_eq!(chat.snapshot_for_ui().awaiting_owner, None);
    }

    #[test]
    fn snapshot_for_ui_deduplicates_known_agents_in_order() {
        let chat = HumanChat::new();
        chat.post_from_agent("builder", "Working on walls.", false).unwrap();
        chat.post_from_agent("inspector", "Checking scripts.", false).unwrap();
        chat.post_from_agent("builder", "Almost done.", false).unwrap();
        let _guard = chat.begin_waiting_for_human(Some("inspector".into()));
        let _guard2 = chat.begin_waiting_for_human(Some("scout".into()));

        let snap = chat.snapshot_for_ui();
        assert_eq!(snap.known_agents, vec!["inspector", "scout", "builder"]);
    }
}
