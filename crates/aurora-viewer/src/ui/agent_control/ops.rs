//! Agent Chat in the AURYN // OPS look, while the overlay is on. Samuel, 11
//! Dec 2026: "too small, doesn't suit the OPS Board HUD, no theme, cannot be
//! resized. Make it so I can also move it about." The overlay's glass and
//! colours, a top bar that moves it, a corner grip that sizes it, and its
//! place kept in the settings (`AurynOpsSettings::chat_rect`, through
//! `AgentChatUiState::ops_rect`). What it does is the drawer's: the same
//! transcript, "To:", Enter to send, Shift+Enter for a new line, Escape to
//! leave the field, the draft the board's "[re: <title>] " starts.

use super::threads;
use super::{
    AgentChatUiState, AgentControlAction, consume_exact_key, dictation_meter, dictation_status, dictation_tip,
    draw_lease_and_approval_section, submit,
};
use crate::theme::Palette;
use crate::ui::auryn_ops::look::{self, CYAN, DIM, PINK, PINK_SOFT, TEXT, alpha};
use crate::ui::auryn_ops::{fit_rect, hdr_job};
use aurora_mcp::{ChatAuthor, ControlView, HumanChatSnapshot, PendingApprovalView};
use egui::{FontId, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};

/// Its size the first time, and the smallest it goes.
pub(super) const DEFAULT: Vec2 = Vec2::new(480.0, 460.0);
pub(super) const MIN: Vec2 = Vec2::new(320.0, 240.0);
const BAR_H: f32 = 40.0;
/// The field and its buttons at the bottom, with a line under them for
/// dictation's status and errors.
const INPUT_H: f32 = 114.0;
/// The field's own height (Send and the microphone beside it).
const FIELD_H: f32 = 62.0;

/// Where it is the first time: under the top bar, in the middle.
pub(super) fn default_rect(work: Rect) -> Rect {
    Rect::from_min_size(pos2(work.center().x - DEFAULT.x / 2.0, work.top() + 44.0), DEFAULT)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ctx: &egui::Context,
    p: &Palette,
    view: &ControlView,
    pending_approval: Option<&PendingApprovalView>,
    chat: &HumanChatSnapshot,
    chat_ui: &mut AgentChatUiState,
    available_agents: &[String],
    quiet: bool,
) -> Option<AgentControlAction> {
    let mut out = None;
    let work = crate::ui::layout::work_area(ctx);
    let rect = fit_rect(
        chat_ui.ops_drag.or(chat_ui.ops_rect).unwrap_or_else(|| default_rect(work)),
        work,
        MIN,
    );
    let mut moved: Option<Rect> = None;
    let mut settled = false;
    egui::Area::new(egui::Id::unique("agent_chat_ops"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .constrain(false)
        .show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(rect.size(), Sense::hover());
            ui.painter().extend(look::glass_shapes(r, 1.0));
            let bar = Rect::from_min_size(r.min, vec2(r.width(), BAR_H));

            // The top bar moves it; its buttons sit over it.
            let handle = ui
                .interact(bar, egui::Id::unique("agent_chat_ops_move"), Sense::drag())
                .on_hover_cursor(egui::CursorIcon::Grab);
            if handle.dragged() {
                moved = Some(rect.translate(handle.drag_delta()));
            }
            settled |= handle.drag_stopped();
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(14.0, 0.0))), |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let title = ui.painter().layout_job(hdr_job("AURYN // CHAT", CYAN, ui.ctx(), 11.0));
                    let (t, _) = ui.allocate_exact_size(title.size(), Sense::hover());
                    ui.painter().galley(t.min, title, CYAN);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if text_button(ui, "×", 18.0, DIM)
                            .on_hover_text(aurora_i18n::tr!("agent-chat-close"))
                            .clicked()
                        {
                            chat_ui.open = false;
                        }
                        if !chat.messages.is_empty() && text_button(ui, aurora_i18n::tr!("agent-chat-clear"), 11.5, DIM).clicked() {
                            chat_ui.error = None;
                            out = Some(AgentControlAction::ClearChat);
                        }
                    });
                });
            });
            look::rule(ui.painter(), r.left(), r.right(), bar.bottom(), true);

            let input = Rect::from_min_max(pos2(r.left(), r.bottom() - INPUT_H), r.max);
            let middle = Rect::from_min_max(pos2(r.left(), bar.bottom()), pos2(r.right(), input.top()));
            ui.scope_builder(egui::UiBuilder::new().max_rect(middle.shrink2(vec2(14.0, 10.0))), |ui| {
                ui.set_max_width(ui.available_width());
                if !quiet {
                    draw_lease_and_approval_section(ui, p, view, pending_approval, &mut out);
                    ui.add_space(8.0);
                }
                if chat.awaiting_reply {
                    let prompt = match &chat.awaiting_owner {
                        Some(owner) => aurora_i18n::tr!("agent-chat-waiting", agent = owner.clone()).to_owned(),
                        None => aurora_i18n::tr!("agent-chat-waiting-generic").to_owned(),
                    };
                    ui.add(egui::Label::new(RichText::new(prompt).size(12.5).strong().color(PINK)).wrap());
                    ui.add_space(6.0);
                }
                thread_tabs(ui, chat, &mut chat_ui.threads);
                ui.add_space(6.0);
                if available_agents.len() >= 2 {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        small(ui, aurora_i18n::tr!("agent-chat-to"), DIM);
                        if pick(ui, aurora_i18n::tr!("agent-chat-all-agents"), chat_ui.target_agent.is_none()) {
                            chat_ui.target_agent = None;
                        }
                        for agent in available_agents {
                            if pick(ui, agent, chat_ui.target_agent.as_deref() == Some(agent.as_str())) {
                                chat_ui.target_agent = Some(agent.clone());
                            }
                        }
                    });
                    ui.add_space(6.0);
                }
                transcript(ui, p, chat, &chat_ui.threads, &mut chat_ui.images);
            });

            // The field.
            look::rule(ui.painter(), r.left(), r.right(), input.top(), false);
            let mut send = false;
            ui.scope_builder(egui::UiBuilder::new().max_rect(input.shrink2(vec2(14.0, 10.0))), |ui| {
                // Placed, not laid out in a row: a row counted the field
                // twice and widened the window past the size he gave it.
                let send_w = 74.0;
                let inner = ui.max_rect();
                let field = Rect::from_min_size(inner.min, vec2(inner.width() - send_w - 10.0, FIELD_H));
                let send_rect = Rect::from_min_size(pos2(field.right() + 10.0, inner.top()), vec2(send_w, 30.0));
                // the microphone under Send, as wide
                let mic_rect = Rect::from_min_size(pos2(send_rect.left(), send_rect.bottom() + 6.0), vec2(send_w, 26.0));
                ui.painter().rect_filled(field, 0.0, alpha(look::NAVY_PLATE, 0.9));
                let input_id = ui.make_persistent_id("agent_chat_input");
                let has_focus = ui.memory(|m| m.has_focus(input_id));
                ui.painter().rect_stroke(
                    field,
                    0.0,
                    Stroke::new(1.0, alpha(CYAN, if has_focus { 0.8 } else { 0.35 })),
                    egui::StrokeKind::Inside,
                );
                if has_focus {
                    if consume_exact_key(ui, egui::Key::Enter, egui::Modifiers::NONE) {
                        send = true;
                        chat_ui.focus_input_next_frame = true;
                    } else if consume_exact_key(ui, egui::Key::Escape, egui::Modifiers::NONE) {
                        ui.memory_mut(|m| m.surrender_focus(input_id));
                    }
                }
                let resp = ui
                    .scope_builder(egui::UiBuilder::new().max_rect(field.shrink(6.0)), |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("agent_chat_ops_input")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                crate::ui::widgets::text_field(ui, true, &mut chat_ui.draft, |buf, ui| {
                                    egui::TextEdit::multiline(buf)
                                        .id(input_id)
                                        .frame(egui::Frame::NONE)
                                        .text_color(TEXT)
                                        .font(FontId::proportional(13.0))
                                        .desired_width(ui.available_width())
                                        .desired_rows(2)
                                        .lock_focus(true)
                                        .hint_text(RichText::new(aurora_i18n::tr!("agent-chat-placeholder")).color(DIM))
                                })
                            })
                            .inner
                    })
                    .inner;
                if chat_ui.focus_input_next_frame {
                    resp.request_focus();
                    chat_ui.focus_input_next_frame = false;
                }
                if send_button(ui, aurora_i18n::tr!("agent-chat-send"), send_rect).clicked() {
                    send = true;
                }
                if chat_ui.dictation.enabled && mic_button(ui, &chat_ui.dictation, mic_rect).clicked() {
                    out = Some(AgentControlAction::Dictate);
                }
                if let Some((line, is_error)) = dictation_status(&chat_ui.dictation) {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(line).size(11.5).color(if is_error { PINK_SOFT } else { CYAN }));
                        if chat_ui.dictation.phase == crate::dictation::Phase::Recording {
                            dictation_meter(ui, chat_ui.dictation.level, 90.0, CYAN, alpha(look::NAVY_PLATE, 0.9));
                        }
                    });
                }
                if let Some(err) = &chat_ui.error {
                    ui.add(egui::Label::new(RichText::new(err).size(11.5).color(PINK_SOFT)).wrap());
                }
            });
            if send {
                submit(chat_ui, &mut out);
            }

            // The corner grip sizes it.
            let grip = Rect::from_min_max(r.max - vec2(18.0, 18.0), r.max);
            let g = ui
                .interact(grip, egui::Id::unique("agent_chat_ops_size"), Sense::drag())
                .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
            for i in 1..=3 {
                let d = 4.0 * i as f32;
                ui.painter().line_segment(
                    [
                        pos2(r.right() - 3.0 - d, r.bottom() - 3.0),
                        pos2(r.right() - 3.0, r.bottom() - 3.0 - d),
                    ],
                    Stroke::new(1.0, alpha(CYAN, if g.hovered() { 0.9 } else { 0.45 })),
                );
            }
            if g.dragged() {
                moved = Some(Rect::from_min_size(rect.min, (rect.size() + g.drag_delta()).max(MIN)));
            }
            settled |= g.drag_stopped();
        });
    if let Some(m) = moved {
        chat_ui.ops_drag = Some(fit_rect(m, work, MIN));
    }
    if settled && let Some(r) = chat_ui.ops_drag.take() {
        chat_ui.ops_rect = Some(r);
        chat_ui.ops_rect_changed = true;
    }
    out
}

/// The messages, newest at the bottom; Auryn's with the pink edge.
fn transcript(ui: &mut egui::Ui, p: &Palette, chat: &HumanChatSnapshot, th: &threads::Threads, images: &mut super::ChatImages) {
    let in_thread = th.open.is_some();
    if !chat.messages.iter().any(|m| th.shows(m)) {
        ui.add(egui::Label::new(RichText::new(aurora_i18n::tr!("agent-chat-empty")).size(12.5).color(DIM)).wrap());
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("agent_chat_transcript")
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width());
            for (idx, msg) in chat.messages.iter().filter(|m| th.shows(m)).enumerate() {
                if idx > 0 {
                    ui.add_space(10.0);
                }
                let (who, color, agent) = match &msg.author {
                    ChatAuthor::Human => {
                        let label = match &msg.target_agent {
                            Some(target) => aurora_i18n::tr!("agent-chat-you-to", agent = target.clone()).to_owned(),
                            None => aurora_i18n::tr!("agent-chat-you").to_owned(),
                        };
                        (label, CYAN, false)
                    }
                    ChatAuthor::Agent { owner } => (owner.clone(), PINK, true),
                };
                let top = ui.cursor().top();
                let indent = if agent { 10.0 } else { 0.0 };
                ui.horizontal_top(|ui| {
                    ui.add_space(indent);
                    ui.vertical(|ui| {
                        let head = ui.painter().layout_job(hdr_job(&who.to_uppercase(), color, ui.ctx(), 10.0));
                        let (h, _) = ui.allocate_exact_size(head.size(), Sense::hover());
                        ui.painter().galley(h.min, head, color);
                        ui.add_space(3.0);
                        ui.add(
                            egui::Label::new(RichText::new(shown_text(&msg.text, in_thread)).size(13.0).color(TEXT))
                                .wrap()
                                .selectable(true),
                        );
                        // the pictures an agent shows with its message
                        if !msg.images.is_empty() {
                            super::draw_message_images(ui, p, images, &msg.images);
                        }
                    });
                });
                if agent {
                    let left = ui.min_rect().left();
                    ui.painter()
                        .line_segment([pos2(left, top), pos2(left, ui.cursor().top())], Stroke::new(2.0, alpha(PINK, 0.8)));
                }
            }
        });
}

fn small(ui: &mut egui::Ui, s: &str, color: egui::Color32) {
    ui.add(egui::Label::new(RichText::new(s).size(11.5).color(color)).selectable(false));
}

fn text_button(ui: &mut egui::Ui, s: &str, size: f32, color: egui::Color32) -> egui::Response {
    let resp = ui.add(
        egui::Label::new(RichText::new(s).size(size).color(color))
            .selectable(false)
            .sense(Sense::click()),
    );
    if resp.hovered() {
        ui.painter().hline(
            resp.rect.left()..=resp.rect.right(),
            resp.rect.bottom(),
            Stroke::new(1.0, alpha(CYAN, 0.5)),
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A "To:" choice: cyan and underlined when it is the one.
fn pick(ui: &mut egui::Ui, s: &str, on: bool) -> bool {
    let color = if on { CYAN } else { DIM };
    let resp = text_button(ui, s, 12.0, color);
    if on {
        ui.painter()
            .hline(resp.rect.left()..=resp.rect.right(), resp.rect.bottom(), Stroke::new(1.5, CYAN));
    }
    resp.clicked()
}

/// The microphone: cyan at rest, pink and lit while it records.
fn mic_button(ui: &mut egui::Ui, d: &crate::dictation::DictationView, rect: Rect) -> egui::Response {
    let recording = d.phase == crate::dictation::Phase::Recording;
    let resp = ui.interact(rect, egui::Id::unique("agent_chat_ops_mic"), Sense::click());
    let color = if recording { PINK } else { CYAN };
    let wash = match (recording, resp.hovered()) {
        (true, _) => 0.38,
        (false, true) => 0.22,
        (false, false) => 0.08,
    };
    ui.painter().rect_filled(rect, 0.0, alpha(color, wash));
    ui.painter()
        .rect_stroke(rect, 0.0, Stroke::new(1.0, alpha(color, 0.8)), egui::StrokeKind::Inside);
    let icon = "microphone-filled";
    if let Some(t) = crate::ui::icons::global(icon) {
        ui.painter().image(
            t.id(),
            Rect::from_center_size(rect.center(), Vec2::splat(rect.height() * 0.7)),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            if recording { TEXT } else { CYAN },
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(dictation_tip(d))
}

fn send_button(ui: &mut egui::Ui, s: &str, rect: Rect) -> egui::Response {
    let resp = ui.interact(rect, egui::Id::unique("agent_chat_ops_send"), Sense::click());
    ui.painter()
        .rect_filled(rect, 0.0, alpha(PINK, if resp.hovered() { 0.32 } else { 0.18 }));
    ui.painter()
        .rect_stroke(rect, 0.0, Stroke::new(1.0, PINK), egui::StrokeKind::Inside);
    let g = ui.painter().layout_job(hdr_job(&s.to_uppercase(), TEXT, ui.ctx(), 11.0));
    ui.painter().galley(rect.center() - g.size() / 2.0, g, TEXT);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// In a thread its tag is said once, in the bar; on All each message keeps it.
fn shown_text(text: &str, in_thread: bool) -> &str {
    match threads::topic_of(text) {
        Some((_, body)) if in_thread => body,
        _ => text,
    }
}

/// All, then each thread newest first, with its unread count in pink.
fn thread_tabs(ui: &mut egui::Ui, chat: &HumanChatSnapshot, th: &mut threads::Threads) {
    let list = th.list(chat);
    if list.is_empty() && th.open.is_none() {
        return;
    }
    let mut pick_to: Option<Option<String>> = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let total = th.unread_total();
        if tab(ui, aurora_i18n::tr!("agent-chat-all"), total, th.open.is_none()) {
            pick_to = Some(None);
        }
        for t in &list {
            let name = if t == threads::GENERAL {
                aurora_i18n::tr!("agent-chat-general").to_owned()
            } else {
                t.clone()
            };
            let n = th.unread.get(t).copied().unwrap_or(0);
            let r = tab(ui, &name, n, th.open.as_deref() == Some(t.as_str()));
            if r {
                pick_to = Some(Some(t.clone()));
            }
        }
    });
    if let Some(p) = pick_to {
        th.open = p;
    }
}

fn tab(ui: &mut egui::Ui, s: &str, unread: usize, on: bool) -> bool {
    let clicked = pick(ui, s, on);
    if unread > 0 {
        ui.label(RichText::new(unread.to_string()).size(10.5).strong().color(PINK));
    }
    clicked
}
