//! The PROJECTS tab of AURYN // OPS and the large panel of one project:
//! Samuel runs the tracker (`tracker`) from here, never from a web page
//! (17 Dec 2026). Every click becomes one inbox action; tracker.json is
//! only read.
//!
//! - the tab: what needs him, the active projects (the focus first, then
//!   by `order`), and the Shipped shelf behind a toggle;
//! - the panel: tasks with tick boxes and one level of sub-tasks, each
//!   task's note and sessions, the History, the Images and the Sessions
//!   (a message box each), and "Finished" with a confirm step.

use super::look::{AMBER, CYAN, DIM, GREEN, LIST, PINK, PINK_SOFT, TEXT, alpha};
use super::tracker::{self, Action, Project, Task, Tracker};
use super::{OpsAction, OpsState, chip, close_x, hdr, hdr_small, link, paint_icon, section, semibold, tab_chip, text};
use crate::settings::AurynOpsSettings;
use egui::{Color32, Rect, Sense, Stroke, Vec2, pos2, vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::SystemTime;

const PANEL_W: f32 = 780.0;
const PANEL_H: f32 = 680.0;
const PANEL_MIN: Vec2 = Vec2::new(520.0, 360.0);
const BAR_H: f32 = 44.0;
const FOOT_H: f32 = 52.0;
const THUMB: Vec2 = Vec2::new(168.0, 118.0);
/// The size thumbnails are decoded at (the large view uses the overlay's
/// own picture loader).
const THUMB_PX: u32 = 384;
/// How long "Sent" stays under the panel.
const STATUS_SECONDS: f64 = 6.0;

/// The panel's pages.
#[derive(Clone, Copy, PartialEq, Eq, Default, Hash, Debug)]
pub enum Page {
    #[default]
    Tasks,
    History,
    Images,
    Sessions,
}

enum Thumb {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

#[derive(Default)]
pub struct TrackerState {
    pub tracker: Option<Arc<Tracker>>,
    pub time: Option<SystemTime>,
    pub error: Option<String>,
    pub pending: tracker::Pending,
    /// The project whose panel is open.
    pub open: Option<String>,
    pub page: Page,
    pub shipped: bool,
    new_task: String,
    /// The task whose "add sub-task" field is open, and its text.
    sub_for: Option<String>,
    new_sub: String,
    new_project: String,
    confirm_finish: bool,
    /// Message boxes: "auryn", "s:<session id>", "n:<need id>".
    drafts: HashMap<String, String>,
    /// The last write's answer: (text, ok, when).
    status: Option<(String, bool, f64)>,
    drag: Option<Rect>,
    /// The task or sub-task whose title is being edited, and the text.
    renaming: Option<(String, String)>,
    /// Focus the rename box on its first frame.
    rename_focus: bool,
    /// Frames left that hold the page at its top: a new project or page
    /// opens at its start, whatever took focus as it was built.
    scroll_top: u8,
    /// The picture shown large on the Images page.
    viewing: Option<usize>,
    /// The session the Sessions page was opened for (a task's chip).
    session_focus: Option<String>,
    thumbs: HashMap<PathBuf, Thumb>,
    thumb_rx: Option<(
        Receiver<(PathBuf, Option<egui::ColorImage>)>,
        Sender<(PathBuf, Option<egui::ColorImage>)>,
    )>,
}

impl TrackerState {
    /// A new tracker.json was read.
    pub fn take(&mut self, read: Result<Tracker, String>, time: SystemTime, now: f64) {
        match read {
            Ok(t) => {
                self.pending.reconcile(&t, now);
                self.tracker = Some(Arc::new(t));
                self.time = Some(time);
                self.error = None;
            }
            // A missing file is no error: the tracker is not set up here.
            Err(e) if e.contains("No such file") => self.error = None,
            Err(e) => self.error = Some(e),
        }
    }

    pub fn open_project(&mut self, id: &str, brain: &Path, now: f64) {
        if self.open.as_deref() != Some(id) {
            self.page = Page::Tasks;
            self.confirm_finish = false;
            self.viewing = None;
            self.sub_for = None;
            self.session_focus = None;
            self.scroll_top = 3;
        }
        self.open = Some(id.to_owned());
        let focused = self.tracker.as_ref().and_then(|t| t.focus_project_id.as_deref()) == Some(id);
        if !focused {
            self.send(brain, Action::Focus { project_id: id.to_owned() }, now, false);
        }
    }

    /// Writes one action into the inbox and shows its effect until
    /// tracker.json agrees. `say`: a "Sent" line under the panel.
    fn send(&mut self, brain: &Path, action: Action, now: f64, say: bool) {
        match tracker::write_action(brain, &action) {
            Ok(_) => {
                match &action {
                    Action::Tick { project_id, task_id, done } => {
                        self.pending.ticks.insert((project_id.clone(), task_id.clone()), (*done, now));
                    }
                    Action::AddTask {
                        project_id,
                        title,
                        parent_task_id,
                    } => self
                        .pending
                        .adds
                        .push((project_id.clone(), parent_task_id.clone(), title.clone(), now)),
                    Action::RenameTask {
                        project_id,
                        task_id,
                        title,
                    } => {
                        self.pending
                            .renames
                            .insert((project_id.clone(), task_id.clone()), (title.clone(), now));
                    }
                    Action::FinishProject { project_id } => {
                        self.pending.finish.insert(project_id.clone(), (true, now));
                    }
                    Action::ReopenProject { project_id } => {
                        self.pending.finish.insert(project_id.clone(), (false, now));
                    }
                    _ => {}
                }
                if say {
                    self.status = Some((aurora_i18n::tr!("ops-tracker-sent").to_owned(), true, now));
                }
            }
            Err(e) => {
                log::warn!("auryn ops: tracker inbox: {e}");
                self.status = Some((
                    aurora_i18n::tr!("ops-tracker-write-failed", error = e.to_string()).to_owned(),
                    false,
                    now,
                ));
            }
        }
    }

    /// Drops what tracker.json never confirmed after a minute.
    pub fn pending_tick(&mut self, now: f64) {
        if let Some(t) = self.tracker.clone() {
            self.pending.reconcile(&t, now);
        }
    }

    /// Whether a project shows as finished: Samuel's click waiting for the
    /// file, else the file's.
    fn finished(&self, p: &Project) -> bool {
        self.pending.finish.get(&p.id).map_or(p.finished(), |(f, _)| *f)
    }

    fn thumb(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
        let (rx, tx) = self.thumb_rx.get_or_insert_with(|| {
            let (tx, rx) = channel();
            (rx, tx)
        });
        while let Ok((p, img)) = rx.try_recv() {
            let t = match img {
                Some(img) => Thumb::Ready(ctx.load_texture(format!("auryn-ops-thumb:{}", p.display()), img, egui::TextureOptions::LINEAR)),
                None => Thumb::Failed,
            };
            self.thumbs.insert(p, t);
        }
        match self.thumbs.get(path) {
            Some(Thumb::Ready(t)) => Some(t.clone()),
            Some(Thumb::Loading | Thumb::Failed) => None,
            None => {
                // Thumbnails are small; a project's few dozen are fine.
                if self.thumbs.len() > 96 {
                    self.thumbs.clear();
                }
                self.thumbs.insert(path.to_owned(), Thumb::Loading);
                let tx = tx.clone();
                let owned = path.to_owned();
                let ctx = ctx.clone();
                let spawned = std::thread::Builder::new().name("auryn-ops-thumb".into()).spawn(move || {
                    let img = image::open(&owned)
                        .map_err(|e| log::warn!("auryn ops: thumbnail {}: {e}", owned.display()))
                        .ok()
                        .map(|i| {
                            let i = i.thumbnail(THUMB_PX, THUMB_PX).to_rgba8();
                            egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw())
                        });
                    let _ = tx.send((owned, img));
                    ctx.request_repaint();
                });
                if spawned.is_err() {
                    self.thumbs.insert(path.to_owned(), Thumb::Failed);
                }
                None
            }
        }
    }

    /// `AURORA_DEMO_OPS`: the tracker's states. False until tracker.json
    /// was read.
    pub fn demo(&mut self, state: &str, brain: &Path, now: f64) -> bool {
        let Some(t) = self.tracker.clone() else { return false };
        let Some(first) = t.active().first().map(|p| p.id.clone()) else {
            return false;
        };
        self.open_project(&first, brain, now);
        match state {
            "project-history" => self.page = Page::History,
            "project-images" => self.page = Page::Images,
            "project-sessions" => self.page = Page::Sessions,
            "project-finish" => self.confirm_finish = true,
            "project-rename" => {
                if let Some(task) = t.project(&first).and_then(|p| p.tasks.iter().find(|t| !t.done)) {
                    self.renaming = Some((task.id.clone(), task.title.clone()));
                    self.rename_focus = true;
                }
            }
            // Samuel ticks the first open task: one inbox file, and the box
            // shows done (amber) until tracker.json agrees.
            "project-tick" => {
                if let Some(task) = t.project(&first).and_then(|p| p.tasks.iter().find(|t| !t.done)) {
                    let action = Action::Tick {
                        project_id: first.clone(),
                        task_id: task.id.clone(),
                        done: true,
                    };
                    self.send(brain, action, now, false);
                }
            }
            "project-sub" => {
                self.sub_for = t
                    .project(&first)
                    .and_then(|p| p.tasks.iter().find(|t| !t.done))
                    .map(|t| t.id.clone());
            }
            _ => {}
        }
        true
    }
}

/// An ISO time as "17 Dec 18:05", in local time.
fn when(iso: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(iso)
        .map(|t| t.with_timezone(&chrono::Local).format("%-d %b %H:%M").to_string())
        .unwrap_or_else(|_| iso.to_owned())
}

/// A tick box, almost square like the theme's switch; amber while the
/// tracker has not confirmed it yet.
fn tick_box(ui: &mut egui::Ui, done: bool, waiting: bool, size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let c = if waiting {
        AMBER
    } else if done {
        GREEN
    } else {
        CYAN
    };
    let fill = if done {
        0.22
    } else if resp.hovered() {
        0.16
    } else {
        0.05
    };
    ui.painter().rect_filled(rect, 0.0, alpha(c, fill));
    ui.painter()
        .rect_stroke(rect, 0.0, Stroke::new(1.0, alpha(c, 0.85)), egui::StrokeKind::Inside);
    if done {
        paint_icon(ui.painter(), "check", rect.center(), size - 3.0, c);
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if waiting {
        resp.on_hover_text(aurora_i18n::tr!("ops-tracker-waiting"))
    } else {
        resp
    }
}

/// A one-line box with an action chip after it; Enter sends too.
fn entry(ui: &mut egui::Ui, buf: &mut String, hint: &str, action: &str, id: egui::Id) -> bool {
    let mut go = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let w = (ui.available_width() - 96.0).max(120.0);
        let r = ui.add(
            egui::TextEdit::singleline(buf)
                .id(id)
                .desired_width(w)
                .text_color(TEXT)
                .hint_text(egui::RichText::new(hint).color(DIM)),
        );
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !buf.trim().is_empty() {
            go = true;
        }
        if chip(ui, action, CYAN, false).clicked() && !buf.trim().is_empty() {
            go = true;
        }
    });
    go
}

/// A few lines' box with a Send chip under it.
fn message_box(ui: &mut egui::Ui, buf: &mut String, hint: &str, id: egui::Id) -> bool {
    let w = ui.available_width();
    ui.add(
        egui::TextEdit::multiline(buf)
            .id(id)
            .desired_width(w)
            .desired_rows(2)
            .text_color(TEXT)
            .hint_text(egui::RichText::new(hint).color(DIM)),
    );
    ui.add_space(4.0);
    let mut sent = false;
    ui.horizontal(|ui| {
        if chip(ui, aurora_i18n::tr!("ops-tracker-send"), PINK, !buf.trim().is_empty()).clicked() && !buf.trim().is_empty() {
            sent = true;
        }
    });
    sent
}

/// A row whose whole width is clickable, with a hover fill behind it.
fn click_row(ui: &mut egui::Ui, id: egui::Id, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let bg = ui.painter().add(egui::Shape::Noop);
    let inner = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
    let resp = ui
        .interact(inner.response.rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter()
            .set(bg, egui::Shape::rect_filled(inner.response.rect, 0.0, alpha(CYAN, 0.07)));
    }
    resp
}

fn progress(ui: &mut egui::Ui, done: usize, total: usize) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 3.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, alpha(CYAN, 0.12));
    if total > 0 {
        let f = done as f32 / total as f32;
        let fill = Rect::from_min_size(r.min, vec2(r.width() * f, r.height()));
        ui.painter().rect_filled(fill, 0.0, alpha(CYAN, 0.8));
    }
}

// ---------------------------------------------------------------- the tab

/// The PROJECTS tab of the board.
pub fn draw_list(ui: &mut egui::Ui, st: &mut OpsState, brain: &Path, now: f64) {
    let t = &mut st.tracker;
    let Some(tr) = t.tracker.clone() else {
        section(ui, |ui| {
            let msg = match &t.error {
                Some(e) => aurora_i18n::tr!("ops-tracker-unreadable", error = e.clone()).to_owned(),
                None => aurora_i18n::tr!("ops-tracker-none").to_owned(),
            };
            text(ui, &msg, 12.0, DIM);
        });
        return;
    };
    let age = t.time.and_then(|x| SystemTime::now().duration_since(x).ok());
    section(ui, |ui| {
        let mut line = super::updated(age, None);
        if t.error.is_some() {
            line = aurora_i18n::tr!("ops-tracker-stale").to_owned();
        }
        text(ui, &line, 11.0, DIM);
    });
    super::rule_below(ui, false);
    let mut open: Option<String> = None;

    // What needs him, from every active project.
    section(ui, |ui| {
        hdr(ui, aurora_i18n::tr!("ops-needs-you"), PINK);
        ui.add_space(6.0);
        if tr.needs_you.is_empty() {
            text(ui, aurora_i18n::tr!("ops-needs-none"), 12.0, DIM);
        }
        for (i, n) in tr.needs_you.iter().enumerate() {
            let name = tr.project(&n.project_id).map_or(n.project_id.as_str(), |p| p.name.as_str());
            let r = click_row(ui, egui::Id::unique(("auryn-ops-tracker-need", i)), |ui| {
                text(ui, &n.question, 13.0, TEXT);
                if !n.why.is_empty() {
                    text(ui, &n.why, 11.5, DIM);
                }
                text(ui, name, 11.0, PINK_SOFT);
            });
            ui.painter()
                .vline(r.rect.left(), r.rect.top() + 2.0..=r.rect.bottom() - 2.0, Stroke::new(2.0, PINK));
            if r.clicked() {
                open = Some(n.project_id.clone());
            }
            ui.add_space(4.0);
        }
    });
    super::rule_below(ui, false);

    // The projects.
    section(ui, |ui| {
        let active = tr.active();
        hdr(
            ui,
            &aurora_i18n::tr!("ops-tracker-projects", count = active.len().to_string()),
            CYAN,
        );
        ui.add_space(6.0);
        for p in active {
            if project_row(ui, t, &tr, p) {
                open = Some(p.id.clone());
            }
        }
        ui.add_space(6.0);
        let shipped = tr.shipped();
        let label = aurora_i18n::tr!("ops-tracker-shipped", count = shipped.len().to_string());
        if link(ui, &label, if t.shipped { CYAN } else { DIM }, 12.0).clicked() {
            t.shipped = !t.shipped;
        }
        if t.shipped {
            ui.add_space(4.0);
            if shipped.is_empty() {
                text(ui, aurora_i18n::tr!("ops-tracker-shipped-none"), 11.5, DIM);
            }
            for p in shipped {
                if project_row(ui, t, &tr, p) {
                    open = Some(p.id.clone());
                }
            }
        }
        ui.add_space(10.0);
        hdr_small(ui, aurora_i18n::tr!("ops-tracker-new-project"));
        ui.add_space(4.0);
        if entry(
            ui,
            &mut t.new_project,
            aurora_i18n::tr!("ops-tracker-new-project-hint"),
            aurora_i18n::tr!("ops-tracker-add"),
            egui::Id::unique("auryn-ops-tracker-new-project"),
        ) {
            let name = std::mem::take(&mut t.new_project).trim().to_owned();
            t.send(brain, Action::AddProject { name, goal: String::new() }, now, true);
        }
        if let Some((s, ok, at)) = &t.status
            && now - at < STATUS_SECONDS
            && t.open.is_none()
        {
            ui.add_space(4.0);
            text(ui, s, 11.5, if *ok { GREEN } else { PINK });
        }
    });
    if let Some(id) = open {
        st.tracker.open_project(&id, brain, now);
    }
}

/// One project in the list; true when clicked.
fn project_row(ui: &mut egui::Ui, t: &TrackerState, tr: &Tracker, p: &Project) -> bool {
    let focus = tr.focus_project_id.as_deref() == Some(p.id.as_str());
    let needs = tr.needs_you.iter().filter(|n| n.project_id == p.id).count();
    let done = p.tasks.iter().filter(|x| t.pending.done(&p.id, &x.id, x.done)).count();
    let total = p.tasks.len();
    let finished = t.finished(p);
    let r = click_row(ui, egui::Id::unique(("auryn-ops-tracker-row", &p.id)), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            semibold(ui, &p.name, 13.0, if finished { DIM } else { TEXT });
            if focus {
                pill(ui, aurora_i18n::tr!("ops-focus"), CYAN);
            }
            if needs > 0 {
                pill(ui, &aurora_i18n::tr!("ops-tracker-need-count", count = needs.to_string()), PINK);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let line = aurora_i18n::tr!("ops-tracker-done-of", done = done.to_string(), total = total.to_string());
                text(ui, &line, 11.0, DIM);
            });
        });
        if !p.goal.is_empty() {
            text(ui, &p.goal, 11.5, DIM);
        }
        ui.add_space(4.0);
        progress(ui, done, total);
    });
    ui.add_space(2.0);
    r.clicked()
}

fn pill(ui: &mut egui::Ui, label: &str, color: Color32) {
    let g = ui.painter().layout_job(super::hdr_job(label, color, ui.ctx(), 9.5));
    let (r, _) = ui.allocate_exact_size(g.size() + vec2(10.0, 4.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, alpha(color, 0.14));
    ui.painter().galley(r.center() - g.size() / 2.0, g, color);
}

// ---------------------------------------------------------------- the panel

/// The large panel of the project open, over the world.
pub fn draw_panel(ctx: &egui::Context, st: &mut OpsState, cfg: &mut AurynOpsSettings, opacity: f32, now: f64, out: &mut Vec<OpsAction>) {
    let brain = super::expand_home(&cfg.brain_dir);
    let Some(id) = st.tracker.open.clone() else { return };
    let Some(tr) = st.tracker.tracker.clone() else { return };
    let Some(p) = tr.project(&id).cloned() else {
        st.tracker.open = None;
        return;
    };
    let work = crate::ui::layout::work_area(ctx);
    let rect = st.tracker.drag.unwrap_or_else(|| {
        let r = match cfg.project_rect {
            Some([x, y, w, h]) => Rect::from_min_size(pos2(x, y), vec2(w, h)),
            None => {
                let size = vec2(PANEL_W.min(work.width() - 40.0), PANEL_H.min(work.height() - 40.0));
                Rect::from_center_size(work.center(), size)
            }
        };
        super::fit_rect(r, work, PANEL_MIN)
    });
    let mut close = false;
    let mut moved: Option<Rect> = None;
    let mut settled = false;
    egui::Area::new(egui::Id::unique(("auryn-ops", "project")))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .constrain(false)
        .show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(rect.size(), Sense::hover());
            ui.painter().extend(super::look::glass_shapes(r, opacity));
            let bar = Rect::from_min_size(r.min, vec2(r.width(), BAR_H));
            let foot = Rect::from_min_max(pos2(r.left(), r.bottom() - FOOT_H), r.max);
            let body = Rect::from_min_max(pos2(r.left(), bar.bottom()), pos2(r.right(), foot.top()));

            let handle = ui
                .interact(bar, egui::Id::unique(("auryn-ops", "project-move")), Sense::drag())
                .on_hover_cursor(egui::CursorIcon::Grab);
            if handle.dragged() {
                moved = Some(rect.translate(handle.drag_delta()));
            }
            settled |= handle.drag_stopped();
            let t = &mut st.tracker;
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(14.0, 0.0))), |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    hdr(ui, &super::board::shorten(&p.name, 40), CYAN);
                    ui.add_space(8.0);
                    let open = p.tasks.iter().filter(|x| !t.pending.done(&p.id, &x.id, x.done)).count();
                    let pages = [
                        (
                            Page::Tasks,
                            aurora_i18n::tr!("ops-tracker-page-tasks", count = open.to_string()).to_owned(),
                        ),
                        (Page::History, aurora_i18n::tr!("ops-tracker-page-history").to_owned()),
                        (
                            Page::Images,
                            aurora_i18n::tr!("ops-tracker-page-images", count = p.images.len().to_string()).to_owned(),
                        ),
                        (
                            Page::Sessions,
                            aurora_i18n::tr!("ops-tracker-page-sessions", count = p.sessions.len().to_string()).to_owned(),
                        ),
                    ];
                    for (page, label) in pages {
                        if tab_chip(ui, &label, t.page == page).clicked() {
                            t.page = page;
                            t.viewing = None;
                            t.session_focus = None;
                            t.scroll_top = 3;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = close_x(ui);
                    });
                });
            });
            super::look::rule(ui.painter(), r.left(), r.right(), bar.bottom(), true);

            ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
                let mut area = egui::ScrollArea::vertical()
                    .id_salt(("auryn-ops-project", &p.id, st.tracker.page))
                    .auto_shrink([false, false]);
                if st.tracker.scroll_top > 0 {
                    st.tracker.scroll_top -= 1;
                    area = area.vertical_scroll_offset(0.0);
                }
                area.show(ui, |ui| {
                    ui.set_width(body.width());
                    ui.set_max_width(body.width());
                    match st.tracker.page {
                        Page::Tasks => draw_tasks(ui, &mut st.tracker, &p, &brain, now),
                        Page::History => draw_history(ui, &p),
                        Page::Images => draw_images(ui, st, &p),
                        Page::Sessions => draw_sessions(ui, &mut st.tracker, &p, &brain, now, out),
                    }
                });
            });

            super::look::rule(ui.painter(), r.left(), r.right(), foot.top(), false);
            ui.scope_builder(egui::UiBuilder::new().max_rect(foot.shrink2(vec2(14.0, 0.0))), |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    draw_foot(ui, &mut st.tracker, &p, &brain, now, out, cfg);
                });
            });

            let grip = Rect::from_min_max(r.max - vec2(18.0, 18.0), r.max);
            let g = ui
                .interact(grip, egui::Id::unique(("auryn-ops", "project-size")), Sense::drag())
                .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
            for i in 1..=3 {
                let d = 4.0 * i as f32;
                ui.painter().line_segment(
                    [
                        pos2(r.right() - 3.0 - d, r.bottom() - 3.0),
                        pos2(r.right() - 3.0, r.bottom() - 3.0 - d),
                    ],
                    Stroke::new(1.0, alpha(CYAN, if g.hovered() { 0.9 } else { 0.45 } * opacity)),
                );
            }
            if g.dragged() {
                moved = Some(Rect::from_min_size(rect.min, (rect.size() + g.drag_delta()).max(PANEL_MIN)));
            }
            settled |= g.drag_stopped();
        });
    if let Some(m) = moved {
        st.tracker.drag = Some(super::fit_rect(m, work, PANEL_MIN));
    }
    if settled && let Some(r) = st.tracker.drag.take() {
        cfg.project_rect = Some([r.left(), r.top(), r.width(), r.height()]);
    }
    if close {
        st.tracker.open = None;
        st.tracker.confirm_finish = false;
    }
}

fn draw_foot(
    ui: &mut egui::Ui,
    t: &mut TrackerState,
    p: &Project,
    brain: &Path,
    now: f64,
    out: &mut Vec<OpsAction>,
    cfg: &AurynOpsSettings,
) {
    let finished = t.finished(p);
    if t.confirm_finish && !finished {
        text(
            ui,
            &aurora_i18n::tr!("ops-tracker-finish-confirm", name = p.name.clone()),
            12.0,
            TEXT,
        );
        if chip(ui, aurora_i18n::tr!("ops-tracker-finish-yes"), GREEN, true).clicked() {
            t.send(brain, Action::FinishProject { project_id: p.id.clone() }, now, true);
            t.confirm_finish = false;
        }
        if chip(ui, aurora_i18n::tr!("ops-tracker-cancel"), DIM, false).clicked() {
            t.confirm_finish = false;
        }
        return;
    }
    if finished {
        if let Some(at) = &p.finished_at {
            text(ui, &aurora_i18n::tr!("ops-tracker-finished-at", at = when(at)), 12.0, GREEN);
        }
        if chip(ui, aurora_i18n::tr!("ops-tracker-reopen"), CYAN, false).clicked() {
            t.send(brain, Action::ReopenProject { project_id: p.id.clone() }, now, true);
        }
    } else if chip(ui, aurora_i18n::tr!("ops-tracker-finish"), GREEN, false).clicked() {
        t.confirm_finish = true;
    }
    if chip(ui, &aurora_i18n::tr!("ops-talk-to", agent = cfg.agent_name.clone()), CYAN, false).clicked() {
        out.push(OpsAction::TalkAbout { title: p.name.clone() });
    }
    if let Some((s, ok, at)) = &t.status
        && now - at < STATUS_SECONDS
    {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(14.0);
            text(ui, s, 11.5, if *ok { GREEN } else { PINK });
        });
    }
}

fn draw_tasks(ui: &mut egui::Ui, t: &mut TrackerState, p: &Project, brain: &Path, now: f64) {
    if !p.goal.is_empty() {
        section(ui, |ui| text(ui, &p.goal, 12.5, LIST));
        super::rule_below(ui, false);
    }
    // What this project asks of him: answered here.
    if !p.needs.is_empty() {
        section(ui, |ui| {
            hdr(ui, aurora_i18n::tr!("ops-needs-you"), PINK);
            for n in &p.needs {
                ui.add_space(8.0);
                text(ui, &n.question, 13.0, TEXT);
                if !n.why.is_empty() {
                    text(ui, &n.why, 11.5, DIM);
                }
                ui.add_space(4.0);
                let key = format!("n:{}", n.id);
                let buf = t.drafts.entry(key.clone()).or_default();
                if entry(
                    ui,
                    buf,
                    aurora_i18n::tr!("ops-tracker-answer-hint"),
                    aurora_i18n::tr!("ops-tracker-answer"),
                    egui::Id::unique(("auryn-ops-tracker-answer", &n.id)),
                ) {
                    let text = t.drafts.remove(&key).unwrap_or_default().trim().to_owned();
                    let action = Action::AnswerNeed {
                        project_id: p.id.clone(),
                        need_id: n.id.clone(),
                        text,
                    };
                    t.send(brain, action, now, true);
                }
            }
        });
        super::rule_below(ui, false);
    }
    section(ui, |ui| {
        // Open tasks first, then the done ones, each in the file's order.
        // The file's state sorts them: a box he just ticked stays under his
        // pointer until tracker.json has it.
        let (open, done): (Vec<&Task>, Vec<&Task>) = p.tasks.iter().partition(|x| !x.done);
        for task in open.iter().chain(done.iter()) {
            task_row(ui, t, p, task, brain, now);
            ui.add_space(6.0);
        }
        for (pid, parent, title, _) in &t.pending.adds {
            if pid == &p.id && parent.is_none() {
                ui.horizontal(|ui| {
                    ui.add_space(26.0);
                    text(ui, &aurora_i18n::tr!("ops-tracker-adding", title = title.clone()), 12.5, DIM);
                });
            }
        }
        ui.add_space(10.0);
        if entry(
            ui,
            &mut t.new_task,
            aurora_i18n::tr!("ops-tracker-add-task-hint"),
            aurora_i18n::tr!("ops-tracker-add"),
            egui::Id::unique(("auryn-ops-tracker-add-task", &p.id)),
        ) {
            let title = std::mem::take(&mut t.new_task).trim().to_owned();
            let action = Action::AddTask {
                project_id: p.id.clone(),
                title,
                parent_task_id: None,
            };
            t.send(brain, action, now, false);
        }
    });
}

fn task_row(ui: &mut egui::Ui, t: &mut TrackerState, p: &Project, task: &Task, brain: &Path, now: f64) {
    let done = t.pending.done(&p.id, &task.id, task.done);
    let waiting = t.pending.waiting(&p.id, &task.id);
    let mut tick: Option<(String, bool)> = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if tick_box(ui, done, waiting, 18.0).clicked() {
            tick = Some((task.id.clone(), !done));
        }
        let w = ui.available_width() - 110.0;
        ui.scope(|ui| {
            ui.set_max_width(w.max(120.0));
            title(
                ui,
                t,
                p,
                &task.id,
                &task.title,
                13.5,
                if done { DIM } else { TEXT },
                done,
                brain,
                now,
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if link(ui, aurora_i18n::tr!("ops-tracker-add-sub"), DIM, 11.0).clicked() {
                t.sub_for = if t.sub_for.as_deref() == Some(task.id.as_str()) {
                    None
                } else {
                    Some(task.id.clone())
                };
                t.new_sub.clear();
            }
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(28.0);
        ui.vertical(|ui| {
            if !task.note.is_empty() {
                text(ui, &task.note, 11.5, DIM);
            }
            if let Some(by) = task.done_by.as_deref().filter(|_| done && !waiting) {
                let at = task.done_at.as_deref().map(when).unwrap_or_default();
                text(
                    ui,
                    &aurora_i18n::tr!("ops-tracker-done-by", who = by.to_owned(), at = at),
                    10.5,
                    GREEN,
                );
            }
            if !task.session_ids.is_empty() {
                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                    for sid in &task.session_ids {
                        let title = p
                            .session(sid)
                            .map_or_else(|| short_id(sid), |s| super::board::shorten(&s.title, 34));
                        if session_chip(ui, &title).clicked() {
                            t.page = Page::Sessions;
                            t.session_focus = Some(sid.clone());
                        }
                    }
                });
            }
            for sub in &task.subtasks {
                let d = t.pending.done(&p.id, &sub.id, sub.done);
                let w = t.pending.waiting(&p.id, &sub.id);
                ui.add_space(3.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if tick_box(ui, d, w, 15.0).clicked() {
                        tick = Some((sub.id.clone(), !d));
                    }
                    title(ui, t, p, &sub.id, &sub.title, 12.5, if d { DIM } else { LIST }, d, brain, now);
                });
            }
            for (pid, parent, title, _) in &t.pending.adds {
                if pid == &p.id && parent.as_deref() == Some(task.id.as_str()) {
                    text(ui, &aurora_i18n::tr!("ops-tracker-adding", title = title.clone()), 12.0, DIM);
                }
            }
            if t.sub_for.as_deref() == Some(task.id.as_str()) {
                ui.add_space(4.0);
                if entry(
                    ui,
                    &mut t.new_sub,
                    aurora_i18n::tr!("ops-tracker-add-sub-hint"),
                    aurora_i18n::tr!("ops-tracker-add"),
                    egui::Id::unique(("auryn-ops-tracker-add-sub", &p.id, &task.id)),
                ) {
                    let title = std::mem::take(&mut t.new_sub).trim().to_owned();
                    let action = Action::AddTask {
                        project_id: p.id.clone(),
                        title,
                        parent_task_id: Some(task.id.clone()),
                    };
                    t.send(brain, action, now, false);
                    t.sub_for = None;
                }
            }
        });
    });
    if let Some((task_id, done)) = tick {
        let action = Action::Tick {
            project_id: p.id.clone(),
            task_id,
            done,
        };
        t.send(brain, action, now, false);
    }
}

/// A task's or a sub-task's title. A click edits it in place; Enter or
/// Save sends `rename_task`, Escape or Cancel leaves it.
#[allow(clippy::too_many_arguments)]
fn title(
    ui: &mut egui::Ui,
    t: &mut TrackerState,
    p: &Project,
    id: &str,
    file: &str,
    size: f32,
    color: Color32,
    done: bool,
    brain: &Path,
    now: f64,
) {
    if t.renaming.as_ref().is_some_and(|(r, _)| r == id) {
        let Some((_, mut buf)) = t.renaming.take() else { return };
        let mut go = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let r = ui.add(
                egui::TextEdit::singleline(&mut buf)
                    .id(egui::Id::unique(("auryn-ops-tracker-rename", &p.id, id)))
                    .desired_width((ui.available_width() - 150.0).max(120.0))
                    .text_color(TEXT),
            );
            if std::mem::take(&mut t.rename_focus) {
                r.request_focus();
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                go = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
            if chip(ui, aurora_i18n::tr!("ops-tracker-save"), CYAN, true).clicked() {
                go = true;
            }
            if chip(ui, aurora_i18n::tr!("ops-tracker-cancel"), DIM, false).clicked() {
                cancel = true;
            }
        });
        let shown = t.pending.title(&p.id, id).unwrap_or(file);
        if go && !buf.trim().is_empty() {
            if buf.trim() != shown {
                let action = Action::RenameTask {
                    project_id: p.id.clone(),
                    task_id: id.to_owned(),
                    title: buf.trim().to_owned(),
                };
                t.send(brain, action, now, false);
            }
        } else if !cancel {
            t.renaming = Some((id.to_owned(), buf));
        }
        return;
    }
    let shown = t.pending.title(&p.id, id).unwrap_or(file).to_owned();
    let mut rt = egui::RichText::new(&shown).size(size).color(color);
    if done {
        rt = rt.strikethrough();
    }
    let r = ui
        .add(egui::Label::new(rt).wrap().selectable(false).sense(Sense::click()))
        .on_hover_cursor(egui::CursorIcon::Text)
        .on_hover_text(aurora_i18n::tr!("ops-tracker-rename-hint"));
    if r.clicked() {
        t.renaming = Some((id.to_owned(), shown));
        t.rename_focus = true;
    }
}

fn short_id(sid: &str) -> String {
    let s = sid.strip_prefix("local_").unwrap_or(sid);
    s.chars().take(8).collect()
}

fn session_chip(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), egui::FontId::proportional(11.0), CYAN);
    let (r, resp) = ui.allocate_exact_size(g.size() + vec2(14.0, 6.0), Sense::click());
    ui.painter()
        .rect_filled(r, 0.0, alpha(CYAN, if resp.hovered() { 0.2 } else { 0.08 }));
    ui.painter().galley(r.center() - g.size() / 2.0, g, CYAN);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn draw_history(ui: &mut egui::Ui, p: &Project) {
    section(ui, |ui| {
        if p.history.is_empty() {
            text(ui, aurora_i18n::tr!("ops-tracker-history-none"), 12.0, DIM);
        }
        // Newest first.
        for h in p.history.iter().rev() {
            let who = if h.who.is_empty() { "auryn" } else { h.who.as_str() };
            let color = if who == "samuel" { PINK_SOFT } else { CYAN };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                semibold(ui, who, 11.5, color);
                text(ui, &when(&h.at), 11.0, DIM);
            });
            text(ui, &h.text, 12.5, TEXT);
            ui.add_space(10.0);
        }
    });
}

fn draw_images(ui: &mut egui::Ui, st: &mut OpsState, p: &Project) {
    let ctx = ui.ctx().clone();
    section(ui, |ui| {
        if p.images.is_empty() {
            text(ui, aurora_i18n::tr!("ops-tracker-images-none"), 12.0, DIM);
            return;
        }
        if let Some(i) = st.tracker.viewing.filter(|i| *i < p.images.len()) {
            let img = &p.images[i];
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if chip(ui, aurora_i18n::tr!("ops-tracker-back"), CYAN, false).clicked() {
                    st.tracker.viewing = None;
                }
                if i > 0 && chip(ui, "◀", CYAN, false).clicked() {
                    st.tracker.viewing = Some(i - 1);
                }
                if i + 1 < p.images.len() && chip(ui, "▶", CYAN, false).clicked() {
                    st.tracker.viewing = Some(i + 1);
                }
                text(ui, &format!("{} / {}", i + 1, p.images.len()), 11.0, DIM);
            });
            ui.add_space(8.0);
            let path = super::expand_home(&img.path);
            let avail = vec2(ui.available_width(), (ui.available_height() - 40.0).max(260.0));
            match st.picture(&ctx, &path) {
                Some(tex) => {
                    let s = tex.size_vec2();
                    let k = (avail.x / s.x).min(avail.y / s.y).min(1.0);
                    ui.add(egui::Image::new(&tex).fit_to_exact_size(s * k));
                }
                None if super::st_picture_failed(&path) => {
                    text(
                        ui,
                        &aurora_i18n::tr!("ops-tracker-image-failed", path = img.path.clone()),
                        12.0,
                        PINK,
                    );
                }
                None => {
                    text(ui, aurora_i18n::tr!("ops-tracker-image-loading"), 12.0, DIM);
                }
            }
            ui.add_space(6.0);
            if !img.caption.is_empty() {
                text(ui, &img.caption, 12.5, TEXT);
            }
            text(ui, &when(&img.at), 11.0, DIM);
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for (i, img) in p.images.iter().enumerate() {
                let path = super::expand_home(&img.path);
                let tex = st.tracker.thumb(&ctx, &path);
                let resp = ui
                    .vertical(|ui| {
                        ui.set_width(THUMB.x);
                        let (r, resp) = ui.allocate_exact_size(THUMB, Sense::click());
                        ui.painter().rect_filled(r, 0.0, alpha(CYAN, 0.06));
                        if let Some(tex) = &tex {
                            let s = tex.size_vec2();
                            let k = (THUMB.x / s.x).min(THUMB.y / s.y);
                            let fit = Rect::from_center_size(r.center(), s * k);
                            ui.painter().image(
                                tex.id(),
                                fit,
                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE, // theme-guard: content — a picture drawn untinted
                            );
                        } else {
                            paint_icon(ui.painter(), "photo", r.center(), 22.0, DIM);
                        }
                        if resp.hovered() {
                            ui.painter().rect_stroke(r, 0.0, Stroke::new(1.0, CYAN), egui::StrokeKind::Inside);
                        }
                        let cap = if img.caption.is_empty() {
                            when(&img.at)
                        } else {
                            super::board::shorten(&img.caption, 40)
                        };
                        text(ui, &cap, 11.0, DIM);
                        resp
                    })
                    .inner;
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    st.tracker.viewing = Some(i);
                }
            }
        });
    });
}

fn draw_sessions(ui: &mut egui::Ui, t: &mut TrackerState, p: &Project, brain: &Path, now: f64, out: &mut Vec<OpsAction>) {
    let mut send: Option<(Option<String>, String)> = None;
    section(ui, |ui| {
        hdr_small(ui, aurora_i18n::tr!("ops-tracker-to-auryn"));
        ui.add_space(4.0);
        let buf = t.drafts.entry("auryn".to_owned()).or_default();
        if message_box(
            ui,
            buf,
            aurora_i18n::tr!("ops-tracker-to-auryn-hint"),
            egui::Id::unique(("auryn-ops-tracker-msg", &p.id)),
        ) {
            send = Some((None, "auryn".to_owned()));
        }
    });
    super::rule_below(ui, false);
    section(ui, |ui| {
        if p.sessions.is_empty() {
            text(ui, aurora_i18n::tr!("ops-tracker-sessions-none"), 12.0, DIM);
        }
        // The session a task's chip asked for comes first.
        let mut list: Vec<&tracker::Session> = p.sessions.iter().collect();
        if let Some(f) = &t.session_focus {
            list.sort_by_key(|s| &s.session_id != f);
        }
        for s in list {
            let focused = t.session_focus.as_deref() == Some(s.session_id.as_str());
            let top = ui.cursor().top();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                semibold(ui, &s.title, 13.0, TEXT);
                let c = match s.state.as_str() {
                    "running" => GREEN,
                    "waiting" => AMBER,
                    _ => DIM,
                };
                if !s.state.is_empty() {
                    pill(ui, &s.state, c);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if link(ui, aurora_i18n::tr!("ops-open-in-claude"), CYAN, 11.0).clicked() {
                        out.push(OpsAction::OpenSession {
                            session_id: s.session_id.clone(),
                            title: s.title.clone(),
                        });
                    }
                });
            });
            if !s.role.is_empty() {
                text(ui, &s.role, 11.5, DIM);
            }
            ui.add_space(4.0);
            let key = format!("s:{}", s.session_id);
            let buf = t.drafts.entry(key.clone()).or_default();
            if message_box(
                ui,
                buf,
                aurora_i18n::tr!("ops-tracker-to-session-hint"),
                egui::Id::unique(("auryn-ops-tracker-msg", &p.id, &s.session_id)),
            ) {
                send = Some((Some(s.session_id.clone()), key));
            }
            if focused {
                let bottom = ui.cursor().top();
                let x = ui.min_rect().left() - 6.0;
                ui.painter().vline(x, top..=bottom, Stroke::new(2.0, CYAN));
            }
            ui.add_space(14.0);
        }
    });
    if let Some((session_id, key)) = send {
        let text = t.drafts.remove(&key).unwrap_or_default().trim().to_owned();
        let action = Action::Message {
            project_id: p.id.clone(),
            session_id,
            text,
        };
        t.send(brain, action, now, true);
    }
}
