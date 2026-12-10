//! Chat and conversations through MCP: the history (comms_read_history), the
//! open conversations (im_sessions_list) and sending (comms_send).
//!
//! Every stream keeps its own lines (`MAX_CHAT` each: the nearby chat, the
//! script debug window, every conversation), so the history reads each one on
//! its own and merges them by time: a busy nearby chat can no longer crowd the
//! IMs, teleport offers and conference lines out of an answer.
//!
//! A conversation is keyed by its session id in `social.ims`: the other
//! resident's key for a 1:1 IM, the group's id for a group chat, the session
//! id of an ad-hoc conference. comms_send with `session_id` posts into it the
//! way the conversation window's input does (`send_session_im` for group
//! chats and conferences, IM_NOTHING_SPECIAL for a 1:1).

use super::*;
use crate::world::ChatKind as Line;
use std::time::Duration;

fn unix(t: SystemTime) -> f64 {
    t.duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// What a line is, as the history names it.
fn line_kind(kind: Line) -> &'static str {
    match kind {
        Line::Local(_) | Line::Own(_) => "local",
        Line::Object(_) | Line::ObjectIm => "script",
        Line::Im => "im",
        Line::System => "system",
        Line::Invite(_) => "teleport_offer",
        Line::InventoryOffer(_) => "inventory_offer",
        Line::Payment(_) => "payment",
    }
}

/// "im", "group" or "conference" for a conversation's session.
fn session_kind(world: &crate::world::World, session: &Uuid) -> &'static str {
    match world.groups.sessions.get(session) {
        Some(s) if s.group => "group",
        Some(_) => "conference",
        None => "im",
    }
}

/// comms_read_history: each stream read on its own (at most `limit` lines of
/// each, newer than `since`), then merged newest first.
fn read_history(world: &crate::world::World, channel_filter: Option<String>, limit: usize, since: Option<f64>) -> Result<Value, McpError> {
    let filter = channel_filter.unwrap_or_else(|| "all".to_string()).to_ascii_lowercase();
    let filter = if filter == "nearby" { "local".to_owned() } else { filter };
    if !matches!(filter.as_str(), "all" | "local" | "script" | "im" | "system") {
        return Err(McpError::InvalidParams(format!(
            "channel_filter '{filter}': use all, local (nearby), script, im or system"
        )));
    }
    let wanted = |kind: &str| match filter.as_str() {
        "all" => true,
        // the conversation streams: IMs and what arrives in them
        "im" => matches!(kind, "im" | "teleport_offer" | "inventory_offer" | "payment"),
        f => f == kind,
    };
    let after = |t: SystemTime| since.is_none_or(|s| unix(t) > s);
    // (time, entry): at most `limit` of each stream, newest first, then merged
    let mut entries: Vec<(f64, Value)> = Vec::new();
    let mut taken = 0;
    for line in world.chat.iter().rev() {
        if taken >= limit || !after(line.time) {
            break;
        }
        let kind = line_kind(line.kind);
        if !wanted(kind) {
            continue;
        }
        taken += 1;
        entries.push((
            unix(line.time),
            json!({
                "kind": kind,
                "time": unix(line.time),
                "from": line.from,
                "source_id": line.source.to_string(),
                "text": line.text,
            }),
        ));
    }
    if filter == "all" || filter == "script" {
        for line in world.script_debug.lines.iter().rev().take(limit) {
            if !after(line.time) {
                break;
            }
            entries.push((
                unix(line.time),
                json!({
                    "kind": "script_debug",
                    "time": unix(line.time),
                    "from": line.from,
                    "source_id": line.source.to_string(),
                    "text": line.text,
                }),
            ));
        }
    }
    if matches!(filter.as_str(), "all" | "im" | "system") {
        for session in &world.social.ims {
            let session_kind = session_kind(world, &session.other);
            let session_name = world.session_title(&session.other);
            let mut taken = 0;
            for line in session.lines.iter().rev() {
                if taken >= limit || !after(line.time) {
                    break;
                }
                // in a conversation, anyone's line (ours, a resident's, an object's) is an IM
                let kind = match line.kind {
                    Line::Own(_) | Line::Local(_) | Line::Object(_) | Line::ObjectIm => "im",
                    k => line_kind(k),
                };
                if !(wanted(kind) || (filter == "im" && kind == "system")) {
                    continue;
                }
                taken += 1;
                entries.push((
                    unix(line.time),
                    json!({
                        "kind": "im",
                        "line_kind": kind,
                        "time": unix(line.time),
                        "session_id": session.other.to_string(),
                        "session_with": session.other.to_string(),
                        "session_kind": session_kind,
                        "session_name": session_name,
                        "from": line.from,
                        "own": line.kind.is_own(),
                        "source_id": line.source.to_string(),
                        "text": line.text,
                    }),
                ));
            }
        }
    }
    entries.sort_by(|a, b| b.0.total_cmp(&a.0));
    entries.truncate(limit);
    let newest = entries.first().map(|(t, _)| *t);
    let messages: Vec<Value> = entries.into_iter().map(|(_, v)| v).collect();
    Ok(json!({
        "count": messages.len(),
        "newest_time": newest,
        "messages": messages,
    }))
}

/// How long the chat server may take to answer a join.
const JOIN_DEADLINE: Duration = Duration::from_secs(15);

/// im_session_join waiting for the ChatSessionRequest reply.
pub(in crate::app) struct PendingJoin {
    session: Uuid,
    started: Instant,
    reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>,
}

impl App {
    /// im_session_join: an open session answers at once; else ask to join it.
    pub(super) fn start_mcp_im_session_join(
        &mut self,
        session: Uuid,
        name: Option<String>,
        reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>,
    ) {
        if session.is_nil() || session == self.world.agent_id {
            let _ = reply_tx.send(Err(McpError::InvalidParams("not a session id".into())));
            return;
        }
        if self.world.groups.sessions.get(&session).is_some_and(|s| s.active && !s.closed) {
            let _ = reply_tx.send(Ok(ViewerResponse::Json(self.mcp_joined(session, true))));
            return;
        }
        if self.world.social.ims.iter().any(|s| s.other == session) && !self.world.is_group_session(&session) {
            let _ = reply_tx.send(Err(McpError::InvalidParams(
                "that is a 1:1 conversation: comms_send with its session_id or target_uuid".into(),
            )));
            return;
        }
        if self.world.groups.is_member(&session) {
            // one of our groups: open its chat as the groups list does
            // (an agent's call: the chat field does not take the keyboard)
            self.world.start_group_chat(session, false);
        } else {
            self.world.rejoin_session(session, name.as_deref().unwrap_or(""));
        }
        self.mcp_bridge.pending_joins.push_back(PendingJoin {
            session,
            started: Instant::now(),
            reply_tx,
        });
    }

    fn mcp_joined(&self, session: Uuid, already: bool) -> Value {
        let info = self.world.groups.sessions.get(&session);
        json!({
            "ok": true,
            "joined": true,
            "already_open": already,
            "session_id": session.to_string(),
            "kind": self.session_kind(&session),
            "name": self.world.session_title(&session),
            "participants": info.map(|i| i.participants.iter().map(|p| json!({
                "id": p.to_string(),
                "name": self.world.social.name_of(p),
            })).collect::<Vec<_>>()),
        })
    }

    pub(super) fn poll_mcp_im_session_joins(&mut self) {
        let now = Instant::now();
        for p in std::mem::take(&mut self.mcp_bridge.pending_joins) {
            let info = self.world.groups.sessions.get(&p.session);
            if info.is_some_and(|s| s.active && !s.closed) {
                let _ = p.reply_tx.send(Ok(ViewerResponse::Json(self.mcp_joined(p.session, false))));
            } else if info.is_none_or(|s| s.closed) {
                self.world.forget_session(p.session);
                let _ = p.reply_tx.send(Err(McpError::InvalidParams(
                    "the chat server says this session no longer exists (or we may not join it)".into(),
                )));
            } else if now.duration_since(p.started) > JOIN_DEADLINE {
                self.world.forget_session(p.session);
                let _ = p.reply_tx.send(Err(McpError::Internal(
                    "the chat server never accepted the join: we are not in that session".into(),
                )));
            } else {
                self.mcp_bridge.pending_joins.push_back(p);
            }
        }
    }

    fn session_kind(&self, session: &Uuid) -> &'static str {
        session_kind(&self.world, session)
    }

    pub(super) fn handle_mcp_comms_read_history(
        &self,
        channel_filter: Option<String>,
        limit: usize,
        since: Option<f64>,
    ) -> Result<ViewerResponse, McpError> {
        read_history(&self.world, channel_filter, limit, since).map(ViewerResponse::Json)
    }

    /// im_sessions_list: every open conversation, most recent first.
    pub(super) fn mcp_im_sessions(&self) -> Value {
        let mut sessions: Vec<(f64, Value)> = self
            .world
            .social
            .ims
            .iter()
            .map(|s| {
                let kind = self.session_kind(&s.other);
                let info = self.world.groups.sessions.get(&s.other);
                let last = s.lines.back();
                let last_time = last.map_or(0.0, |l| unix(l.time));
                (
                    last_time,
                    json!({
                        "session_id": s.other.to_string(),
                        "kind": kind,
                        "name": self.world.session_title(&s.other),
                        "participants": info.map(|i| i.participants.iter().map(|p| json!({
                            "id": p.to_string(),
                            "name": self.world.social.name_of(p),
                        })).collect::<Vec<_>>()),
                        "active": info.map_or(true, |i| i.active && !i.closed),
                        "closed": info.is_some_and(|i| i.closed),
                        "text_muted": info.is_some_and(|i| i.text_muted),
                        "unread": s.unread,
                        "typing": self.world.social.is_typing(&s.other),
                        "lines": s.lines.len(),
                        "last_time": last.map(|l| unix(l.time)),
                        "last_from": last.map(|l| l.from.clone()),
                        "last_text": last.map(|l| l.text.chars().take(200).collect::<String>()),
                    }),
                )
            })
            .collect();
        sessions.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut sessions: Vec<Value> = sessions.into_iter().map(|(_, v)| v).collect();
        // group chats and conferences joined but with no line yet have no IM entry
        for (sid, g) in &self.world.groups.sessions {
            if !self.world.social.ims.iter().any(|s| s.other == *sid) {
                sessions.push(json!({
                    "session_id": sid.to_string(),
                    "kind": self.session_kind(sid),
                    "name": self.world.session_title(sid),
                    "participants": g.participants.iter().map(|p| json!({
                        "id": p.to_string(),
                        "name": self.world.social.name_of(p),
                    })).collect::<Vec<_>>(),
                    "active": g.active && !g.closed,
                    "closed": g.closed,
                    "text_muted": g.text_muted,
                    "unread": 0,
                    "typing": false,
                    "lines": 0,
                }));
            }
        }
        json!({ "count": sessions.len(), "sessions": sessions })
    }

    pub(super) fn handle_mcp_comms_send(
        &mut self,
        message: String,
        channel: i32,
        chat_type: ChatKind,
        target_uuid: Option<Uuid>,
        session_id: Option<Uuid>,
    ) -> Result<ViewerResponse, McpError> {
        if message.is_empty() {
            return Err(McpError::InvalidParams("message is empty".into()));
        }
        if let Some(session) = session_id {
            if self.world.is_group_session(&session) {
                let info = self.world.groups.sessions.get(&session).cloned().unwrap_or_default();
                if info.text_muted {
                    return Err(McpError::PermissionDenied("a moderator muted our text in this session".into()));
                }
                let before = self
                    .world
                    .social
                    .ims
                    .iter()
                    .find(|s| s.other == session)
                    .map_or(0, |s| s.lines.len());
                self.world.send_session_im(session, &message);
                // read back: our line is the session's newest, as the window shows it
                let posted = self.world.social.ims.iter().find(|s| s.other == session).is_some_and(|s| {
                    s.lines.len() > before || s.lines.back().is_some_and(|l| l.kind.is_own() && l.text.contains(message.trim()))
                });
                let closed = self.world.groups.sessions.get(&session).is_some_and(|s| s.closed);
                if !posted {
                    return Err(McpError::Internal(
                        "the session is not joined yet (a login conversation still restoring): nothing was sent, try again shortly".into(),
                    ));
                }
                return Ok(ViewerResponse::Json(json!({
                    "sent": true,
                    "mode": self.session_kind(&session),
                    "session_id": session.to_string(),
                    "session_name": self.world.session_title(&session),
                    "session_active": info.active,
                    "session_closed": closed,
                    "message": message,
                })));
            }
            if !self.world.social.ims.iter().any(|s| s.other == session) {
                return Err(McpError::InvalidParams(format!(
                    "no open conversation {session} (im_sessions_list lists them; use target_uuid to start an IM with a resident)"
                )));
            }
            // a 1:1 conversation's session is keyed by the resident
            return self.mcp_send_im(session, message);
        }
        if let Some(target) = target_uuid {
            if self.world.is_group_session(&target) {
                // a group or conference id given as target_uuid: post into it rather than IM a non-avatar
                return self.handle_mcp_comms_send(message, channel, chat_type, None, Some(target));
            }
            return self.mcp_send_im(target, message);
        }
        let ct = match chat_type {
            ChatKind::Whisper => aurora_net::ChatType::Whisper,
            ChatKind::Normal => aurora_net::ChatType::Normal,
            ChatKind::Shout => aurora_net::ChatType::Shout,
        };
        // the same RLVa filter the chat bar's line goes through
        // (@sendchat, @sendchannel, @redirchat), asked first so a
        // refused line is reported instead of claimed as said
        let outgoing = self.world.rlva.outgoing_chat(&message, channel, ct);
        let altered = match outgoing.as_slice() {
            [] => {
                return Err(McpError::PermissionDenied(format!(
                    "an RLVa restriction (@sendchat / @sendchannel) keeps this line off channel {channel}"
                )));
            }
            [
                NetCommand::Chat {
                    message: m, channel: c, ..
                },
            ] => m != &message || *c != channel,
            _ => true,
        };
        self.send(NetCommand::Chat {
            message: message.clone(),
            channel,
            chat_type: ct,
        });
        Ok(ViewerResponse::Json(json!({
            "sent": true,
            "rlva_altered": altered,
            "mode": "chat",
            "channel": channel,
            "chat_type": format!("{ct:?}"),
            "message": message,
        })))
    }

    fn mcp_send_im(&mut self, to: Uuid, message: String) -> Result<ViewerResponse, McpError> {
        // sent first, through the RLVa boundary (@sendim): a refused IM is reported, not echoed as ours
        self.mcp_send(NetCommand::SendIm {
            to,
            message: message.clone(),
        })?;
        self.world.own_im(to, &message);
        Ok(ViewerResponse::Json(json!({
            "sent": true,
            "mode": "im",
            "target_uuid": to.to_string(),
            "session_id": to.to_string(),
            "message": message,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{ChatLine, Origin, World};

    const CONF: Uuid = Uuid::from_u128(0xC0F);
    const JANE: Uuid = Uuid::from_u128(2);

    fn line(at: SystemTime, from: &str, text: &str, kind: Line) -> ChatLine {
        ChatLine {
            time: at,
            from: from.into(),
            text: text.into(),
            kind,
            source: Uuid::nil(),
            origin: Origin::Live,
            blocked: false,
            beyond_range: false,
            speaker: Default::default(),
            private_history: false,
        }
    }

    /// A conference IM, then a teleport offer, then 2500 lines of a busy
    /// nearby chat: the IM and the offer still come back.
    fn busy_world() -> World {
        let mut w = World::new(std::sync::Arc::new(crate::scene::avatar::AvatarLibrary::load()));
        let t0 = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let mut info = crate::world::groups::SessionInfo::default();
        info.name = "Attila Katana Conference".into();
        w.groups.sessions.insert(CONF, info);
        w.conversation_line(CONF, line(t0, "Attila Katana", "hello conference", Line::Im));
        w.conversation_line(JANE, line(t0 + Duration::from_secs(1), "Jane", "come over", Line::Invite(7)));
        for i in 0..2500 {
            w.chat.push_back(line(
                t0 + Duration::from_secs(10 + i),
                "Stranger",
                &format!("spam {i}"),
                Line::Local(aurora_net::ChatType::Normal),
            ));
        }
        w
    }

    #[test]
    fn busy_nearby_chat_cannot_push_ims_out() {
        let w = busy_world();
        let v = read_history(&w, Some("im".into()), 50, None).unwrap();
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2, "{v}");
        // newest first: the offer, then the conference line with its session
        assert_eq!(msgs[0]["line_kind"], "teleport_offer");
        assert_eq!(msgs[1]["session_id"], CONF.to_string());
        assert_eq!(msgs[1]["session_kind"], "conference");
        assert_eq!(msgs[1]["session_name"], "Attila Katana Conference");
        assert_eq!(msgs[1]["text"], "hello conference");
    }

    #[test]
    fn all_is_merged_by_time_and_since_reads_only_what_is_new() {
        let w = busy_world();
        let v = read_history(&w, None, 2000, None).unwrap();
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2000);
        let times: Vec<f64> = msgs.iter().map(|m| m["time"].as_f64().unwrap()).collect();
        assert!(times.windows(2).all(|p| p[0] >= p[1]), "newest first");
        // everything after the IMs: only the nearby chat
        let after = 1_800_000_000.0 + 2.0;
        let v = read_history(&w, Some("all".into()), 3000, Some(after)).unwrap();
        assert_eq!(v["count"], 2500);
        // since before them: both IMs come back too, among the 2500 local lines
        let v = read_history(&w, Some("all".into()), 3000, Some(1_800_000_000.0 - 1.0)).unwrap();
        let msgs = v["messages"].as_array().unwrap();
        assert!(msgs.iter().any(|m| m["session_id"] == CONF.to_string()));
        assert!(read_history(&w, Some("bogus".into()), 10, None).is_err());
    }
}
