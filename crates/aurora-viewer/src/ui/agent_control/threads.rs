//! The Agent Chat by topic (Samuel, 11 Dec 2026: "I will click on a session
//! to chat about it, but in the meantime your chat out of context from other
//! sessions are coming up in that same agent chatting window").
//!
//! The thread key is the tag every message already carries: a leading
//! `[re: <title>] `, which a board card writes for Samuel and Auryn puts on
//! each reply. Untagged messages are General. Nothing changes on the wire:
//! the text keeps its tag, the window only sorts by it.

use aurora_mcp::{ChatAuthor, HumanChatMessage, HumanChatSnapshot};
use std::collections::HashMap;

/// General: the messages with no tag.
pub const GENERAL: &str = "";

/// The topic of a message and its words without the tag, or None when it
/// has no `[re: …]` at its start.
pub fn topic_of(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim_start().strip_prefix("[re:")?;
    let end = rest.find(']')?;
    let topic = rest[..end].trim();
    (!topic.is_empty()).then(|| (topic, rest[end + 1..].trim_start()))
}

/// The thread a message belongs to.
pub fn thread_of(msg: &HumanChatMessage) -> &str {
    topic_of(&msg.text).map_or(GENERAL, |(t, _)| t)
}

/// What Samuel's words go out as, in the thread open: the thread's tag in
/// front, unless he wrote one himself.
pub fn outgoing(thread: Option<&str>, text: &str) -> String {
    match thread {
        Some(t) if t != GENERAL && topic_of(text).is_none() => format!("[re: {t}] {text}"),
        _ => text.to_owned(),
    }
}

/// What the window keeps of the threads between frames.
#[derive(Debug, Default, Clone)]
pub struct Threads {
    /// The thread shown: None is All.
    pub open: Option<String>,
    /// The newest message id seen in each thread.
    seen: HashMap<String, u64>,
    /// The newest id when the viewer first saw the chat: older messages
    /// are not news.
    baseline: Option<u64>,
    /// Agent messages not seen yet, by thread; the board's dots read it.
    pub unread: HashMap<String, usize>,
}

impl Threads {
    /// The threads with one open.
    #[cfg(test)]
    pub fn opened(topic: &str) -> Self {
        Self {
            open: Some(topic.to_owned()),
            ..Default::default()
        }
    }

    /// Counts what is unread, then marks as seen what the window shows when
    /// it is open: one thread, or every thread on All.
    pub fn update(&mut self, chat: &HumanChatSnapshot, window_open: bool) {
        let newest = chat.messages.iter().map(|m| m.id).max().unwrap_or(0);
        let baseline = *self.baseline.get_or_insert(if window_open { 0 } else { newest });
        if window_open {
            match &self.open {
                Some(t) => {
                    self.seen.insert(t.clone(), newest);
                }
                None => {
                    for m in &chat.messages {
                        self.seen.insert(thread_of(m).to_owned(), newest);
                    }
                }
            }
        }
        self.unread.clear();
        for m in &chat.messages {
            if !matches!(m.author, ChatAuthor::Agent { .. }) {
                continue;
            }
            let t = thread_of(m);
            if m.id > baseline.max(self.seen.get(t).copied().unwrap_or(0)) {
                *self.unread.entry(t.to_owned()).or_default() += 1;
            }
        }
    }

    pub fn unread_total(&self) -> usize {
        self.unread.values().sum()
    }

    /// The threads to offer, newest first: those with messages, and the one
    /// open even if it is still empty.
    pub fn list(&self, chat: &HumanChatSnapshot) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for m in chat.messages.iter().rev() {
            let t = thread_of(m);
            if !out.iter().any(|o| o == t) {
                out.push(t.to_owned());
            }
        }
        if let Some(t) = &self.open
            && !out.contains(t)
        {
            out.insert(0, t.clone());
        }
        out
    }

    /// Whether a message shows in the thread open.
    pub fn shows(&self, msg: &HumanChatMessage) -> bool {
        self.open.as_deref().is_none_or(|t| thread_of(msg) == t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: u64, agent: bool, text: &str) -> HumanChatMessage {
        HumanChatMessage {
            id,
            timestamp_ms: id,
            author: if agent {
                ChatAuthor::Agent { owner: "Auryn".into() }
            } else {
                ChatAuthor::Human
            },
            target_agent: None,
            text: text.into(),
            expecting_reply: false,
            images: Vec::new(),
        }
    }

    fn snap(messages: Vec<HumanChatMessage>) -> HumanChatSnapshot {
        HumanChatSnapshot {
            messages,
            unread_for_human: 0,
            awaiting_reply: false,
            awaiting_owner: None,
            known_agents: Vec::new(),
        }
    }

    #[test]
    fn the_tag_is_the_thread() {
        assert_eq!(topic_of("[re: Lantern Bed] is it done?"), Some(("Lantern Bed", "is it done?")));
        assert_eq!(topic_of("  [re:Hub rewards]ok"), Some(("Hub rewards", "ok")));
        assert_eq!(topic_of("[re: ] nothing"), None);
        assert_eq!(topic_of("no tag [re: X]"), None);
        assert_eq!(topic_of("[re: never closed"), None);
        assert_eq!(outgoing(Some("Lantern Bed"), "is it done?"), "[re: Lantern Bed] is it done?");
        assert_eq!(outgoing(Some("Lantern Bed"), "[re: Other] x"), "[re: Other] x");
        assert_eq!(outgoing(Some(GENERAL), "hi"), "hi");
        assert_eq!(outgoing(None, "hi"), "hi");
    }

    /// Samuel reads the Lantern Bed thread: a reply on the cinema does not
    /// show there, and counts as unread on its own card and on All.
    #[test]
    fn a_reply_on_another_topic_stays_in_its_thread() {
        let mut th = Threads::opened("Lantern Bed");
        let mut chat = snap(vec![msg(1, false, "[re: Lantern Bed] is it done?")]);
        th.update(&chat, true);
        chat.messages.push(msg(2, true, "[re: Lantern Bed] Yes, packaged."));
        chat.messages.push(msg(3, true, "[re: Cinema] The screen is up."));
        chat.messages.push(msg(4, true, "Good morning."));
        th.update(&chat, true);
        let shown: Vec<u64> = chat.messages.iter().filter(|m| th.shows(m)).map(|m| m.id).collect();
        assert_eq!(shown, vec![1, 2]);
        assert_eq!(th.unread.get("Lantern Bed"), None);
        assert_eq!(th.unread.get("Cinema"), Some(&1));
        assert_eq!(th.unread.get(GENERAL), Some(&1));
        assert_eq!(th.unread_total(), 2);
        assert_eq!(th.list(&chat), vec!["", "Cinema", "Lantern Bed"]);

        // All shows everything, and reading it clears every count.
        th.open = None;
        th.update(&chat, true);
        assert_eq!(chat.messages.iter().filter(|m| th.shows(m)).count(), 4);
        assert_eq!(th.unread_total(), 0);
    }

    /// What was there before the viewer looked is not news; what comes
    /// while the window is closed is.
    #[test]
    fn unread_starts_from_what_was_there() {
        let mut th = Threads::default();
        let mut chat = snap(vec![msg(5, true, "[re: Old] done")]);
        th.update(&chat, false);
        assert_eq!(th.unread_total(), 0);
        chat.messages.push(msg(6, true, "[re: New] started"));
        th.update(&chat, false);
        assert_eq!(th.unread.get("New"), Some(&1));
        // His own messages are never unread.
        chat.messages.push(msg(7, false, "[re: New] thanks"));
        th.update(&chat, false);
        assert_eq!(th.unread_total(), 1);
    }
}
