//! The agents' control bar & local Agent Chat drawer: several MCP agents share
//! this logged-in viewer by taking turns with the control lease
//! (`aurora_mcp::LeaseManager`), and the person at the viewer sees who is
//! working and why, is asked first (Allow / Not now), can take the viewer back,
//! chooses how it is shared (Ask me, Let agents in, or Hold), and can open a
//! local-only two-way chat drawer to ask questions or give instructions to
//! connected MCP agents.
//!
//! When `--mcp` is enabled and no lease/approval is active, a compact subtle
//! `Agent` pill sits in the top bar (with an unread badge whenever an agent
//! posts a reply or question). Chat, IMs and everything else keep working
//! beneath it.

use super::widgets::{self, ActionKind, CountSize, NoticeKind, UnreadCount, action_button};
use crate::theme::Palette;
use aurora_mcp::{ChatAuthor, ControlView, HumanChatSnapshot, HumanMode, MAX_HUMAN_CHAT_MESSAGE_BYTES, PendingApprovalView};
use egui::{Align2, RichText, Vec2};

const WIDTH: f32 = 380.0;
const BUTTON: Vec2 = Vec2::new(104.0, 28.0);
const SEND_BUTTON: Vec2 = Vec2::new(82.0, 26.0);
const CLEAR_BUTTON: Vec2 = Vec2::new(70.0, 22.0);
const PILL_BUTTON: Vec2 = Vec2::new(86.0, 24.0);
const TRANSCRIPT_MAX_HEIGHT: f32 = 180.0;

#[derive(Default)]
pub struct AgentChatUiState {
    pub open: bool,
    pub draft: String,
    pub error: Option<String>,
    /// Tracks whether we already auto-opened for the current `awaiting_reply` wave
    /// so the user can still collapse the drawer without it snapping back open.
    pub auto_opened_for_await: bool,
    pub focus_input_next_frame: bool,
}

pub enum AgentControlAction {
    Allow(String),
    NotNow(String),
    ApproveAction(String),
    DenyAction(String),
    TakeBack,
    Mode(HumanMode),
    SendMessage(String),
    ClearChat,
}

fn minutes(secs: u64) -> String {
    secs.div_ceil(60).max(1).to_string()
}

pub fn show(
    ctx: &egui::Context,
    p: &Palette,
    view: &ControlView,
    pending_approval: Option<&PendingApprovalView>,
    chat: &HumanChatSnapshot,
    chat_ui: &mut AgentChatUiState,
) -> Option<AgentControlAction> {
    if chat.awaiting_reply && !chat_ui.auto_opened_for_await {
        chat_ui.open = true;
        chat_ui.auto_opened_for_await = true;
        chat_ui.focus_input_next_frame = true;
    } else if !chat.awaiting_reply {
        chat_ui.auto_opened_for_await = false;
    }

    let quiet = view.active.is_none()
        && view.asking.is_none()
        && view.queue.is_empty()
        && view.mode != HumanMode::Hold
        && pending_approval.is_none();

    let mut out = None;

    // Compact subtle pill when idle and the chat drawer is closed.
    if quiet && !chat_ui.open {
        egui::Area::new(egui::Id::unique("agent_control_bar"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 44.0))
            .constrain(true)
            .show(ctx, |ui| {
                widgets::overlay(ui, p, egui::Margin::symmetric(6, 4), |ui| {
                    ui.horizontal(|ui| {
                        let resp = action_button(
                            ui,
                            p,
                            "message-circle-filled",
                            aurora_i18n::tr!("agent-chat-toggle"),
                            ActionKind::Flat,
                            PILL_BUTTON,
                        );
                        if resp.clicked() {
                            chat_ui.open = true;
                            chat_ui.focus_input_next_frame = true;
                        }
                        if chat.unread_for_human > 0 {
                            let badge_anchor = egui::pos2(resp.rect.right() - 2.0, resp.rect.top() + 2.0);
                            UnreadCount::new(chat.unread_for_human, CountSize::Bar).paint(ui.painter(), p, badge_anchor, Align2::RIGHT_TOP);
                        }
                    });
                });
            });
        return None;
    }

    egui::Area::new(egui::Id::unique("agent_control_bar"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 44.0))
        .constrain(true)
        .show(ctx, |ui| {
            widgets::overlay(ui, p, egui::Margin::same(12), |ui| {
                ui.set_width(WIDTH);

                if !quiet {
                    draw_lease_and_approval_section(ui, p, view, pending_approval, &mut out);
                    widgets::divider(ui, p);
                }

                draw_agent_chat_section(ui, p, chat, chat_ui, &mut out);
            });
        });

    out
}

fn draw_lease_and_approval_section(
    ui: &mut egui::Ui,
    p: &Palette,
    view: &ControlView,
    pending_approval: Option<&PendingApprovalView>,
    out: &mut Option<AgentControlAction>,
) {
    if let Some(req) = pending_approval {
        ui.label(
            RichText::new(aurora_i18n::tr!("agent-control-approval", tool = req.tool.clone()))
                .size(13.5)
                .strong()
                .color(p.ink),
        );
        if !req.summary.is_empty() {
            ui.label(RichText::new(req.summary.clone()).size(12.0).color(p.ink));
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if action_button(ui, p, "check", aurora_i18n::tr!("agent-control-allow"), ActionKind::Primary, BUTTON).clicked() {
                *out = Some(AgentControlAction::ApproveAction(req.id.clone()));
            }
            if action_button(ui, p, "clock", aurora_i18n::tr!("agent-control-not-now"), ActionKind::Flat, BUTTON).clicked() {
                *out = Some(AgentControlAction::DenyAction(req.id.clone()));
            }
        });
        if view.asking.is_some() || view.active.is_some() || view.mode == HumanMode::Hold {
            widgets::divider(ui, p);
        }
    }
    if let Some(ask) = &view.asking {
        ui.label(
            RichText::new(aurora_i18n::tr!("agent-control-asks", agent = ask.owner.clone()))
                .size(14.0)
                .strong()
                .color(p.ink),
        );
        let purpose = if ask.purpose.is_empty() {
            aurora_i18n::tr!("agent-control-no-purpose").to_owned()
        } else {
            ask.purpose.clone()
        };
        ui.label(RichText::new(purpose).size(12.5).color(p.ink));
        ui.label(
            RichText::new(aurora_i18n::tr!("agent-control-minutes", minutes = minutes(ask.ttl_seconds)))
                .size(11.5)
                .color(p.muted),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if action_button(ui, p, "check", aurora_i18n::tr!("agent-control-allow"), ActionKind::Primary, BUTTON).clicked() {
                *out = Some(AgentControlAction::Allow(ask.owner.clone()));
            }
            if action_button(ui, p, "clock", aurora_i18n::tr!("agent-control-not-now"), ActionKind::Flat, BUTTON).clicked() {
                *out = Some(AgentControlAction::NotNow(ask.owner.clone()));
            }
        });
        if let Some(secs) = view.asking_auto_in_secs {
            ui.label(
                RichText::new(aurora_i18n::tr!("agent-control-auto-in", seconds = secs.to_string()))
                    .size(11.0)
                    .color(p.muted_dim),
            );
        }
        widgets::divider(ui, p);
    } else if let Some(active) = &view.active {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(WIDTH - BUTTON.x - 12.0);
                ui.label(
                    RichText::new(aurora_i18n::tr!("agent-control-working", agent = active.owner.clone()))
                        .size(13.5)
                        .strong()
                        .color(p.ink),
                );
                if !active.purpose.is_empty() {
                    ui.label(RichText::new(active.purpose.clone()).size(12.0).color(p.ink));
                }
                ui.label(
                    RichText::new(aurora_i18n::tr!("agent-control-left", minutes = minutes(active.remaining_seconds)))
                        .size(11.0)
                        .color(p.muted),
                );
            });
            if action_button(
                ui,
                p,
                "hand-stop",
                aurora_i18n::tr!("agent-control-take-back"),
                ActionKind::Danger,
                BUTTON,
            )
            .on_hover_text(aurora_i18n::tr!("agent-control-take-back-hint"))
            .clicked()
            {
                *out = Some(AgentControlAction::TakeBack);
            }
        });
        widgets::divider(ui, p);
    } else if view.mode == HumanMode::Hold {
        ui.label(
            RichText::new(aurora_i18n::tr!("agent-control-held"))
                .size(13.0)
                .strong()
                .color(p.ink),
        );
    }
    let waiting: Vec<&str> = view
        .queue
        .iter()
        .filter(|q| view.asking.as_ref().is_none_or(|a| a.owner != q.owner))
        .map(|q| q.owner.as_str())
        .collect();
    if !waiting.is_empty() {
        ui.label(
            RichText::new(aurora_i18n::tr!("agent-control-waiting", agents = waiting.join(", ")))
                .size(11.5)
                .color(p.muted),
        );
    }
    ui.horizontal(|ui| {
        for (mode, label) in [
            (HumanMode::Ask, aurora_i18n::tr!("agent-control-mode-ask")),
            (HumanMode::Auto, aurora_i18n::tr!("agent-control-mode-auto")),
            (HumanMode::Hold, aurora_i18n::tr!("agent-control-mode-hold")),
        ] {
            if ui.selectable_label(view.mode == mode, label).clicked() && view.mode != mode {
                *out = Some(AgentControlAction::Mode(mode));
            }
        }
    });
}

fn draw_agent_chat_section(
    ui: &mut egui::Ui,
    p: &Palette,
    chat: &HumanChatSnapshot,
    chat_ui: &mut AgentChatUiState,
    out: &mut Option<AgentControlAction>,
) {
    ui.horizontal(|ui| {
        let icon = if chat_ui.open { "chevron-up" } else { "chevron-down" };
        let toggle = action_button(
            ui,
            p,
            icon,
            aurora_i18n::tr!("agent-chat-title"),
            ActionKind::Flat,
            Vec2::new(136.0, 22.0),
        );
        if toggle.clicked() {
            chat_ui.open = !chat_ui.open;
            if chat_ui.open {
                chat_ui.focus_input_next_frame = true;
            }
        }
        if !chat_ui.open && chat.unread_for_human > 0 {
            let anchor = egui::pos2(toggle.rect.right() + 6.0, toggle.rect.center().y);
            UnreadCount::new(chat.unread_for_human, CountSize::Bar).paint(ui.painter(), p, anchor, Align2::LEFT_CENTER);
        }
        if chat_ui.open && !chat.messages.is_empty() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if action_button(
                    ui,
                    p,
                    "trash-filled",
                    aurora_i18n::tr!("agent-chat-clear"),
                    ActionKind::Flat,
                    CLEAR_BUTTON,
                )
                .clicked()
                {
                    chat_ui.error = None;
                    *out = Some(AgentControlAction::ClearChat);
                }
            });
        }
    });

    if !chat_ui.open {
        return;
    }

    ui.add_space(6.0);

    if chat.awaiting_reply {
        let prompt = match &chat.awaiting_owner {
            Some(owner) => aurora_i18n::tr!("agent-chat-waiting", agent = owner.clone()).to_owned(),
            None => aurora_i18n::tr!("agent-chat-waiting-generic").to_owned(),
        };
        widgets::notice(ui, p, NoticeKind::Question, |ui| {
            ui.label(RichText::new(prompt).size(12.0).strong().color(p.ink));
        });
        ui.add_space(6.0);
    }

    widgets::surface(ui, p, |ui| {
        ui.set_width((WIDTH - 24.0).max(160.0));
        if chat.messages.is_empty() {
            ui.add(egui::Label::new(RichText::new(aurora_i18n::tr!("agent-chat-empty")).size(11.5).color(p.muted)).wrap());
        } else {
            egui::ScrollArea::vertical()
                .id_salt("agent_chat_transcript")
                .max_height(TRANSCRIPT_MAX_HEIGHT)
                .auto_shrink([false, true])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for (idx, msg) in chat.messages.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(6.0);
                        }
                        let (author_label, author_color) = match &msg.author {
                            ChatAuthor::Human => (aurora_i18n::tr!("agent-chat-you").to_owned(), p.teal),
                            ChatAuthor::Agent { owner } => (owner.clone(), p.violet_light),
                        };
                        ui.label(RichText::new(author_label).size(11.5).strong().color(author_color));
                        ui.add(
                            egui::Label::new(RichText::new(&msg.text).size(12.0).color(p.ink))
                                .wrap()
                                .selectable(true),
                        );
                    }
                });
        }
    });

    ui.add_space(6.0);

    let mut submit = false;
    ui.horizontal(|ui| {
        let input_w = (WIDTH - SEND_BUTTON.x - 8.0).max(120.0);
        let resp = widgets::text_field(ui, true, &mut chat_ui.draft, |buf, _| {
            egui::TextEdit::singleline(buf)
                .id_salt("agent_chat_input")
                .desired_width(input_w)
                .hint_text(aurora_i18n::tr!("agent-chat-placeholder"))
        });
        if chat_ui.focus_input_next_frame {
            resp.request_focus();
            chat_ui.focus_input_next_frame = false;
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            submit = true;
            chat_ui.focus_input_next_frame = true;
        }
        if action_button(
            ui,
            p,
            "send-filled",
            aurora_i18n::tr!("agent-chat-send"),
            ActionKind::Primary,
            SEND_BUTTON,
        )
        .clicked()
        {
            submit = true;
        }
    });

    if submit {
        let trimmed = chat_ui.draft.trim();
        if trimmed.len() > MAX_HUMAN_CHAT_MESSAGE_BYTES {
            chat_ui.error = Some(aurora_i18n::tr!("agent-chat-too-long", max = MAX_HUMAN_CHAT_MESSAGE_BYTES.to_string()).to_owned());
        } else if !trimmed.is_empty() {
            let text = trimmed.to_owned();
            chat_ui.draft.clear();
            chat_ui.error = None;
            *out = Some(AgentControlAction::SendMessage(text));
        }
    }

    if let Some(err) = &chat_ui.error {
        ui.add_space(4.0);
        ui.label(RichText::new(err).size(11.5).color(p.danger));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    fn idle_view() -> ControlView {
        ControlView {
            mode: HumanMode::Ask,
            active: None,
            asking: None,
            asking_auto_in_secs: None,
            queue: Vec::new(),
        }
    }

    fn empty_chat() -> HumanChatSnapshot {
        HumanChatSnapshot {
            messages: Vec::new(),
            unread_for_human: 0,
            awaiting_reply: false,
            awaiting_owner: None,
        }
    }

    fn run_frame(
        ctx: &egui::Context,
        p: &Palette,
        events: Vec<egui::Event>,
        view: &ControlView,
        chat: &HumanChatSnapshot,
        chat_ui: &mut AgentChatUiState,
    ) -> Option<AgentControlAction> {
        let mut action = None;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024.0, 768.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            action = show(ui.ctx(), p, view, None, chat, chat_ui);
        });
        out.textures_delta.clear();
        action
    }

    #[test]
    fn awaiting_reply_auto_opens_drawer_and_claims_keyboard_for_submit() {
        let ctx = egui::Context::default();
        let p = Theme::default().palette();
        let view = idle_view();
        let mut chat = empty_chat();
        let mut ui_state = AgentChatUiState::default();

        // Idle & closed stays closed.
        let _ = run_frame(&ctx, &p, vec![], &view, &chat, &mut ui_state);
        assert!(!ui_state.open);

        // Agent asks a question -> drawer auto-opens and requests input focus.
        chat.awaiting_reply = true;
        chat.awaiting_owner = Some("builder".into());
        let _ = run_frame(&ctx, &p, vec![], &view, &chat, &mut ui_state);
        assert!(ui_state.open);
        assert!(ui_state.auto_opened_for_await);

        // Next frame: input has focus so world movement keys (WASD) are suppressed.
        let _ = run_frame(&ctx, &p, vec![egui::Event::Text("go north".into())], &view, &chat, &mut ui_state);
        assert!(ctx.egui_wants_keyboard_input(), "typing in agent chat must block world WASD");
        assert_eq!(ui_state.draft, "go north");

        // Pressing Enter emits SendMessage and clears draft.
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        };
        let act = run_frame(&ctx, &p, vec![enter], &view, &chat, &mut ui_state);
        assert!(matches!(act, Some(AgentControlAction::SendMessage(ref s)) if s == "go north"));
        assert!(ui_state.draft.is_empty());
    }

    #[test]
    fn oversized_message_sets_inline_error_instead_of_sending() {
        let ctx = egui::Context::default();
        let p = Theme::default().palette();
        let view = idle_view();
        let chat = empty_chat();
        let mut ui_state = AgentChatUiState {
            open: true,
            draft: "x".repeat(MAX_HUMAN_CHAT_MESSAGE_BYTES + 10),
            focus_input_next_frame: true,
            ..Default::default()
        };

        let _ = run_frame(&ctx, &p, vec![], &view, &chat, &mut ui_state);
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        };
        let act = run_frame(&ctx, &p, vec![enter], &view, &chat, &mut ui_state);
        assert!(act.is_none());
        assert!(ui_state.error.is_some());
    }
}
