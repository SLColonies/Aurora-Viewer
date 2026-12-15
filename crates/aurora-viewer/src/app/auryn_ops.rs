//! The app's side of the AURYN // OPS overlay (`ui::auryn_ops`): its
//! chime, the agent chat it opens, the eyepiece's voice pings on channel
//! 717, and the saving of its settings.

use super::App;
use crate::ui::auryn_ops::{self, OpsAction, signals};
use aurora_net::{ChatType, NetCommand};
use std::time::Instant;

impl App {
    pub(super) fn draw_auryn_ops(&mut self, ctx: &egui::Context, projector: &crate::ui::hud::Projector) {
        let before = self.settings.auryn_ops.clone();
        // Who is near, for the Desk's tags and greetings: keys go to the
        // overlay only, which matches them against the feed and draws none.
        if self.auryn_ops.wants_radar(&self.settings.auryn_ops) {
            let nearby: Vec<(String, Option<egui::Pos2>, f32)> = crate::ui::people::nearby(&self.world)
                .into_iter()
                .map(|(id, _, pos, metres)| {
                    let head = projector.project(pos + glam::Vec3::Z * 1.1).map(|(p, _)| p);
                    (id.to_string(), head, metres)
                })
                .collect();
            self.auryn_ops.desk_radar(&self.settings.auryn_ops, &nearby, ctx.input(|i| i.time));
        }
        let visible = self.windows_drawn();
        // The cards' dots: agent replies on their topic he has not read.
        self.auryn_ops.chat_unread = self.mcp_bridge.agent_chat_ui.threads.unread.clone();
        let mut actions = auryn_ops::show(ctx, &mut self.auryn_ops, &mut self.settings.auryn_ops, visible);
        if let Some(demo) = self.ops_demo.clone() {
            // `<state>+clean`: the other windows closed, to compare with the mockup.
            let (state, clean) = match demo.strip_suffix("+clean") {
                Some(s) => (s.to_owned(), true),
                None => (demo.clone(), false),
            };
            if clean {
                self.ops_demo_clean = true;
            }
            if self
                .auryn_ops
                .demo(&state, &self.settings.auryn_ops, ctx.input(|i| i.time), &mut actions)
            {
                self.ops_demo = None;
            }
        }
        if self.ops_demo_clean {
            self.panels.people = false;
            self.panels.chat = false;
        }
        if self.settings.auryn_ops != before {
            self.settings.save();
        }
        // The agent chat lists Auryn even before it wrote: "To: Auryn".
        let agent = self.settings.auryn_ops.agent_name.clone();
        let pinned = &mut self.mcp_bridge.agent_chat_ui.pinned_agents;
        if self.settings.auryn_ops.enabled && !agent.is_empty() {
            if pinned.first() != Some(&agent) {
                *pinned = vec![agent];
            }
        } else {
            pinned.clear();
        }
        for a in actions {
            match a {
                OpsAction::Chime => self.ops_chime(),
                OpsAction::AskAbout { title, question } => self.ops_ask_about(&title, &question),
                OpsAction::TalkTo(agent) => self.ops_talk_to(&agent),
                OpsAction::OpenSession { session_id, title } => self.ops_open_session(ctx, &session_id, &title),
                OpsAction::TalkAbout { title } => self.ops_talk_about(&title),
                OpsAction::DraftIm { request } => self.ops_draft_im(&request),
                OpsAction::OfferTeleport { avatar_key } => self.ops_offer_teleport(&avatar_key),
                OpsAction::Avatar { key, im } => match key.parse::<uuid::Uuid>() {
                    Ok(id) if im => self.on_ctx_action(crate::ui::context::CtxAction::Im(id)),
                    Ok(id) => self.on_ctx_action(crate::ui::context::CtxAction::Profile(id)),
                    Err(_) => log::warn!("auryn ops: a ticket's avatar does not read"),
                },
            }
        }
        self.ops_eyepiece();
    }

    fn ops_chime(&mut self) {
        if !self.settings.auryn_ops.chime {
            return;
        }
        let Some(engine) = self.audio_engine.as_ref() else {
            return;
        };
        let clip = self
            .ops_chime_clip
            .get_or_insert_with(|| aurora_audio::SoundClip::from_pcm(&signals::chime(), 1, signals::SAMPLE_RATE));
        engine.play_clip(aurora_audio::Channel::Ui, clip, 1.0);
    }

    fn ops_open_chat(&mut self, agent: &str) {
        let chat = &mut self.mcp_bridge.agent_chat_ui;
        chat.open = true;
        chat.focus_input_next_frame = true;
        chat.target_agent = (!agent.is_empty()).then(|| agent.to_owned());
    }

    fn ops_talk_to(&mut self, agent: &str) {
        self.ops_open_chat(agent);
        self.mcp_bridge.agent_chat_ui.threads.open = None;
    }

    /// A need: the chat opens to Auryn with the question quoted as Auryn's.
    fn ops_ask_about(&mut self, title: &str, question: &str) {
        let agent = self.settings.auryn_ops.agent_name.clone();
        if let Some(h) = self.mcp_bridge.server_handle.as_ref() {
            let text = aurora_i18n::tr!("ops-chat-asking", title = title.to_owned(), question = question.to_owned());
            let text = format!("[re: {title}] {text}");
            if let Err(e) = h.human_chat.post_from_agent(&agent, &text, false) {
                log::warn!("auryn ops: question not quoted in the agent chat: {e}");
            }
        }
        self.ops_open_chat(&agent);
        self.ops_open_thread(title);
    }

    /// The chat shows that card's thread; what he types goes out with its
    /// tag, so the draft starts empty.
    fn ops_open_thread(&mut self, title: &str) {
        let chat = &mut self.mcp_bridge.agent_chat_ui;
        chat.threads.open = Some(title.to_owned());
        if chat.draft.trim_start().starts_with("[re:") {
            chat.draft.clear();
        }
    }

    /// A board row: the chat opens to the agent with "[re: <title>] "
    /// ready for Samuel's words.
    fn ops_talk_about(&mut self, title: &str) {
        let agent = self.settings.auryn_ops.agent_name.clone();
        self.ops_open_chat(&agent);
        self.ops_open_thread(title);
    }

    /// "Draft IM" on a Desk player: Samuel's request goes to the agent as
    /// his own message, and the chat opens for its answer. The agent drafts;
    /// nothing is sent to the player.
    fn ops_draft_im(&mut self, request: &str) {
        let agent = self.settings.auryn_ops.agent_name.clone();
        if let Some(h) = self.mcp_bridge.server_handle.as_ref()
            && let Err(e) = h.human_chat.post_from_human(request, (!agent.is_empty()).then(|| agent.clone()))
        {
            log::warn!("auryn ops: draft request not sent to the agent chat: {e}");
        }
        self.ops_open_chat(&agent);
    }

    /// The viewer's own teleport-offer box, as the People menu opens it:
    /// Samuel writes the message and sends it.
    fn ops_offer_teleport(&mut self, avatar_key: &str) {
        match avatar_key.parse::<uuid::Uuid>() {
            Ok(id) => self.on_ctx_action(crate::ui::context::CtxAction::OfferTeleport(id)),
            Err(_) => log::warn!("auryn ops: a Desk row's avatar does not read"),
        }
    }

    fn ops_open_session(&mut self, ctx: &egui::Context, session_id: &str, title: &str) {
        let template = self.settings.auryn_ops.session_url.trim();
        if template.is_empty() {
            ctx.copy_text(format!("{title} ({session_id})"));
            self.auryn_ops.mark_copied(session_id, ctx.input(|i| i.time));
            // Claude to the front, so the session can be found in its list.
            #[cfg(target_os = "macos")]
            if let Err(e) = std::process::Command::new("open").args(["-a", "Claude"]).spawn() {
                log::warn!("auryn ops: Claude not brought forward: {e}");
            }
        } else {
            let url = template.replace("{session_id}", session_id);
            crate::ui::chat::open_web_link(ctx, &url);
        }
    }

    /// "eyepiece:talk 1" every 5 s on channel 717 while our voice is heard,
    /// "eyepiece:talk 0" once it stops (LSL `AURYN_Ops_Eyepiece` v0.3.0).
    fn ops_eyepiece(&mut self) {
        let on = self.settings.auryn_ops.enabled && self.settings.auryn_ops.eyepiece_voice && self.in_world();
        let line = if on {
            // The same detector as the lip sync and the name tag.
            let speaking = self.voice.own_activity().1;
            self.auryn_ops.eyepiece.tick(speaking, Instant::now())
        } else {
            self.auryn_ops.eyepiece.stop()
        };
        if let Some(line) = line
            && self.in_world()
        {
            self.send(NetCommand::Chat {
                message: line.to_owned(),
                channel: signals::EYEPIECE_CHANNEL,
                chat_type: ChatType::Normal,
            });
        }
    }
}
