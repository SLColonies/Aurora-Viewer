//! AURYN // OPS: Samuel's brain HUD, drawn by the viewer over the world and
//! seen by him alone. It shows the board Auryn keeps
//! (auryn/brain/board.json) and the files Auryn sends him
//! (auryn/brain/outbox/*.json), as the mockup he approved
//! (auryn/brain/overlay-mockup, v4):
//!
//! - collapsed, a hex badge under the mini-map: the magenta number is what
//!   needs him, the slow cyan ring says it is alive, the face pulses while
//!   anything waits on him;
//! - a toast left of the badge, with a chime, for every new need and every
//!   new delivery; a click acts on it;
//! - the board (a click on the badge, or Cmd+Shift+B): the focus and its
//!   steps, what needs him, the counts, and a ticker over the bottom bar;
//! - the viewer of Auryn's pictures.
//!
//! The agent chat stays Aurora's own (`ui/agent_control.rs`): a need opens
//! it, addressed to Auryn, with the question quoted.
//!
//! The files are read by a thread that polls their modification times once
//! a second; the frame only takes what it sends.

pub mod board;
pub mod desk;
pub mod look;
pub mod outbox;
pub mod signals;

use self::board::{Board, Need};
use self::look::{CYAN, DIM, LIST, PINK, PINK_SOFT, TEXT, alpha};
use self::outbox::Manifest;
use crate::settings::{AurynOpsSettings, OpsCorner};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2, pos2, text::LayoutJob, vec2};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, SystemTime};

const BOARD_W: f32 = 410.0;
/// The board on its PLAYERS face: a row holds a name, a pill and three buttons.
const PLAYERS_W: f32 = 520.0;
const TOAST_W: f32 = 330.0;
const TOAST_SECONDS: f64 = 7.0;
const TICKER: Vec2 = Vec2::new(760.0, 28.0);
const VIEWER_W: f32 = 820.0;
const VIEWER_IMG_H: f32 = 620.0;
/// Margin from the screen's edges when not under the mini-map.
const EDGE: f32 = 22.0;
/// Needs listed before "+N more".
const TOP_NEEDS: usize = 3;
/// More new needs than this at once make one toast, not a row of them.
const TOASTS_AT_ONCE: usize = 3;

/// What the overlay asks of the app.
pub enum OpsAction {
    /// A toast came up: play the chime (if on).
    Chime,
    /// Open the agent chat to Auryn about a need.
    AskAbout { title: String, question: String },
    /// Open the agent chat to an agent.
    TalkTo(String),
    /// "open in Claude".
    OpenSession { session_id: String, title: String },
    /// "Draft IM" on a Desk player: ask the agent, as Samuel, to draft it.
    /// He copies the draft and sends it himself.
    DraftIm { request: String },
    /// The viewer's own teleport-offer box for this avatar: he sends it.
    OfferTeleport { avatar_key: String },
}

/// The board's two faces.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Board,
    Players,
}

/// The Welcome Desk's side of the overlay (`desk`).
#[derive(Default)]
struct DeskState {
    client: Option<desk::Client>,
    feed: Option<desk::Feed>,
    time: Option<SystemTime>,
    error: Option<String>,
    /// The last write's answer, shown under the list for a few seconds.
    status: Option<(String, bool, f64)>,
    /// Refs with a write on its way: their buttons wait.
    pending: HashSet<String>,
    /// Who is worth a toast, and when it last said so.
    greeter: desk::Greeter,
    /// This frame's tags over Desk players' heads.
    tags: Vec<Tag>,
    /// When the radar last looked for someone to greet (ctx time).
    radar_at: f64,
    /// `AURORA_DEMO_OPS=greet`: a tag mid-screen for its stage (the demo
    /// world has nobody in it).
    demo_tag: Option<String>,
}

/// A small DESK tag over a Desk player's head: their stage, and how far.
struct Tag {
    at: Pos2,
    stage: String,
    metres: f32,
}

/// A greeting toast stays this long: it asks something, unlike the others.
const GREET_SECONDS: f64 = 20.0;

/// Seconds since the epoch, for the twelve hours between two greetings.
fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

enum ToastKind {
    Need(Need),
    Needs,
    Sent {
        manifest: String,
    },
    /// A Desk player near him or just online: "Draft hello" asks Auryn.
    Greet {
        request: String,
    },
}

struct Toast {
    kind: ToastKind,
    head: String,
    line: String,
    sub: String,
}

/// What the polling thread sends.
enum Feed {
    Board(Result<Board, String>, SystemTime),
    Outbox(Vec<Manifest>),
}

struct Poller {
    rx: Receiver<Feed>,
    stop: Arc<AtomicBool>,
    dir: PathBuf,
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Expand {
    more: bool,
    running: bool,
    waiting: bool,
    shipped: bool,
    settings: bool,
}

#[derive(Default)]
struct PictureViewer {
    open: bool,
    /// Index into `OpsState::pictures`.
    index: usize,
    zoom: f32,
    pan: Vec2,
}

enum Picture {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

#[derive(Default)]
pub struct OpsState {
    poller: Option<Poller>,
    board: Option<Board>,
    board_error: Option<String>,
    board_time: Option<SystemTime>,
    seen_needs: Option<HashSet<String>>,
    outbox: Vec<Manifest>,
    seen_out: Option<HashSet<String>>,
    toasts: VecDeque<Toast>,
    toast: Option<(Toast, f64)>,
    pub board_open: bool,
    opened_at: f64,
    expand: Expand,
    viewer: PictureViewer,
    pictures: HashMap<PathBuf, Picture>,
    picture_rx: Option<(
        Receiver<(PathBuf, Option<egui::ColorImage>)>,
        std::sync::mpsc::Sender<(PathBuf, Option<egui::ColorImage>)>,
    )>,
    pub eyepiece: signals::Eyepiece,
    /// The session whose id was just copied, and when: its row says so.
    copied: Option<(String, f64)>,
    pub tab: Tab,
    desk: DeskState,
}

/// `~` at the start of a path is the home folder.
pub fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map_or_else(|| PathBuf::from(path), |h| PathBuf::from(h).join(rest)),
        None => PathBuf::from(path),
    }
}

fn spawn_poller(dir: PathBuf) -> Poller {
    let (tx, rx) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let board_path = dir.join("board.json");
    let out_dir = dir.join("outbox");
    let spawned = std::thread::Builder::new().name("auryn-ops".into()).spawn(move || {
        let mut board_stamp = None;
        let mut out_stamp = None;
        let mut first = true;
        while !flag.load(Ordering::Relaxed) {
            let stamp = std::fs::metadata(&board_path).and_then(|m| m.modified()).ok();
            if stamp != board_stamp || first {
                board_stamp = stamp;
                let read = std::fs::read_to_string(&board_path)
                    .map_err(|e| e.to_string())
                    .and_then(|t| Board::parse(&t).map_err(|e| e.to_string()));
                if tx.send(Feed::Board(read, stamp.unwrap_or_else(SystemTime::now))).is_err() {
                    return;
                }
            }
            let stamp = outbox::stamp(&out_dir);
            if stamp != out_stamp || first {
                out_stamp = stamp;
                if tx.send(Feed::Outbox(outbox::scan(&out_dir))).is_err() {
                    return;
                }
            }
            first = false;
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    if let Err(e) = spawned {
        log::warn!("auryn ops: no polling thread: {e}");
    }
    Poller { rx, stop, dir }
}

/// The pictures of the outbox, oldest first: (manifest id, caption, path).
fn pictures(outbox: &[Manifest], dir: &Path) -> Vec<(String, String, PathBuf)> {
    outbox
        .iter()
        .flat_map(|m| m.images().map(move |f| (m.id.clone(), m.caption.clone(), f.resolve(dir))))
        .collect()
}

fn read_picture(path: &Path) -> Option<egui::ColorImage> {
    let img = image::open(path)
        .map_err(|e| log::warn!("auryn ops: picture {}: {e}", path.display()))
        .ok()?;
    // Big enough for the viewer zoomed in, small enough for the UI's texture.
    let img = img.thumbnail(4096, 4096).to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

impl OpsState {
    /// Takes what the polling thread read; queues the toasts of what is new.
    fn feed(&mut self, ctx: &egui::Context, cfg: &AurynOpsSettings) {
        let dir = expand_home(&cfg.brain_dir);
        if self.poller.as_ref().is_none_or(|p| p.dir != dir) {
            self.poller = Some(spawn_poller(dir));
            self.seen_needs = None;
            self.seen_out = None;
        }
        self.feed_desk(ctx, cfg);
        let Some(poller) = &self.poller else { return };
        let mut feeds = Vec::new();
        loop {
            match poller.rx.try_recv() {
                Ok(f) => feeds.push(f),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.poller = None;
                    break;
                }
            }
        }
        for f in feeds {
            match f {
                Feed::Board(Ok(board), time) => {
                    self.board_error = None;
                    self.board_time = Some(time);
                    self.toast_needs(&board);
                    self.board = Some(board);
                    ctx.request_repaint();
                }
                Feed::Board(Err(e), _) => {
                    // A file being rewritten reads short: keep the last board.
                    self.board_error = Some(e);
                }
                Feed::Outbox(list) => {
                    self.toast_outbox(&list);
                    self.outbox = list;
                    ctx.request_repaint();
                }
            }
        }
    }

    /// Starts, stops or re-points the Desk thread, and takes what it read.
    fn feed_desk(&mut self, ctx: &egui::Context, cfg: &AurynOpsSettings) {
        if !cfg.desk_enabled || cfg.desk_url.trim().is_empty() {
            self.desk.client = None;
            return;
        }
        let url = cfg.desk_url.trim().to_owned();
        if self.desk.client.as_ref().is_none_or(|c| c.url != url) {
            let journal = expand_home(&cfg.brain_dir).join("desk").join("journal.jsonl");
            self.desk.client = Some(desk::spawn(url, expand_home(&cfg.desk_key_file), journal, ctx.clone()));
        }
        let now = ctx.input(|i| i.time);
        let Some(client) = &self.desk.client else { return };
        let mut msgs = Vec::new();
        loop {
            match client.try_recv() {
                Ok(m) => msgs.push(m),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.desk.client = None;
                    break;
                }
            }
        }
        for m in msgs {
            match m {
                desk::Msg::Feed(Ok(feed), time) => {
                    // Always, so the baseline stays true with the toasts off.
                    let came = self.desk.greeter.arrived(&feed, unix_now());
                    if cfg.desk_toasts {
                        for g in came {
                            self.toast_greet(g);
                        }
                    }
                    self.desk.error = None;
                    self.desk.time = Some(time);
                    self.desk.feed = Some(feed);
                }
                desk::Msg::Feed(Err(e), _) => self.desk.error = Some(e),
                desk::Msg::Wrote { name, action, result } => {
                    self.desk.pending.clear();
                    let (line, ok) = match result {
                        Ok(()) => (desk_done_line(action, &name), true),
                        Err(e) => (aurora_i18n::tr!("ops-desk-refused", name = name, reason = e).to_owned(), false),
                    };
                    self.desk.status = Some((line, ok, now));
                }
            }
            ctx.request_repaint();
        }
    }

    /// A Desk player near him or just online, put to him once.
    fn toast_greet(&mut self, g: desk::Greet) {
        let head = match g.near {
            Some(m) => aurora_i18n::tr!("ops-toast-near", metres = (m.round() as i64).to_string()).to_owned(),
            None => aurora_i18n::tr!("ops-toast-online").to_owned(),
        };
        let mut sub = g.who.stage_label.clone();
        let why = if g.who.why.is_empty() {
            g.who.next.as_deref().map(|n| format!("next: {n}"))
        } else {
            Some(g.who.why.clone())
        };
        if let Some(w) = why {
            sub = if sub.is_empty() { w } else { format!("{sub} · {w}") };
        }
        self.toasts.push_back(Toast {
            kind: ToastKind::Greet {
                request: g.who.hello_request(g.near),
            },
            head,
            line: g.who.name.clone(),
            sub: board::shorten(&sub, 80),
        });
    }

    /// Whether the app should look for avatars nearby this frame.
    pub fn wants_radar(&self, cfg: &AurynOpsSettings) -> bool {
        cfg.enabled && cfg.desk_enabled && self.desk.feed.is_some()
    }

    /// The avatars near Samuel this frame: (key, where on screen, metres).
    /// Desk players inside the radius get a tag; once a second, those not
    /// greeted lately get a toast and a "met" line in the journal. The keys
    /// go no further than this.
    pub fn desk_radar(&mut self, cfg: &AurynOpsSettings, nearby: &[(String, Option<Pos2>, f32)], now: f64) {
        self.desk.tags.clear();
        let Some(feed) = &self.desk.feed else { return };
        let radius = cfg.desk_radar_m.max(1.0);
        for (key, at, metres) in nearby {
            if *metres > radius {
                continue;
            }
            if let (Some(at), Some(f)) = (at, feed.by_key(key)) {
                self.desk.tags.push(Tag {
                    at: *at,
                    stage: f.stage_label,
                    metres: *metres,
                });
            }
        }
        if now - self.desk.radar_at < 1.0 {
            return;
        }
        self.desk.radar_at = now;
        let list: Vec<(String, f32)> = nearby.iter().map(|(k, _, m)| (k.clone(), *m)).collect();
        let greets = self.desk.greeter.near(feed, &list, radius, unix_now());
        let journal = expand_home(&cfg.brain_dir).join("desk").join("journal.jsonl");
        for g in greets {
            let m = g.near.unwrap_or_default().round() as i64;
            desk::write_journal(&journal, "met", &g.who.name, Some(&format!("{m} m away")));
            if cfg.desk_toasts {
                self.toast_greet(g);
            }
        }
    }

    /// Posts a Desk write for a row; its buttons wait for the answer.
    fn desk_post(&mut self, post: desk::Post) {
        if let Some(c) = &self.desk.client {
            self.desk.pending.insert(post.reference.clone());
            c.send(post);
        }
    }

    fn toast_needs(&mut self, board: &Board) {
        let keys: HashSet<String> = board.needs_samuel.iter().map(Need::key).collect();
        // The first read only learns what is there: no toast for the backlog.
        let Some(seen) = self.seen_needs.as_mut() else {
            self.seen_needs = Some(keys);
            return;
        };
        let fresh: Vec<Need> = board::new_needs(seen, board).into_iter().cloned().collect();
        seen.extend(keys);
        if fresh.len() > TOASTS_AT_ONCE {
            self.toasts.push_back(Toast {
                kind: ToastKind::Needs,
                head: aurora_i18n::tr!("ops-toast-needs-you").to_owned(),
                line: aurora_i18n::tr!("ops-toast-many", count = fresh.len().to_string()).to_owned(),
                sub: aurora_i18n::tr!("ops-toast-open-board").to_owned(),
            });
            return;
        }
        for n in fresh {
            self.toasts.push_back(Toast {
                head: aurora_i18n::tr!("ops-toast-needs-you").to_owned(),
                line: board::shorten(&n.question, 70),
                sub: aurora_i18n::tr!("ops-toast-tap-open", title = n.title.clone()).to_owned(),
                kind: ToastKind::Need(n),
            });
        }
    }

    fn toast_outbox(&mut self, list: &[Manifest]) {
        let ids: HashSet<String> = list.iter().map(|m| m.id.clone()).collect();
        let Some(seen) = self.seen_out.as_mut() else {
            self.seen_out = Some(ids);
            return;
        };
        for m in list.iter().filter(|m| !seen.contains(&m.id)) {
            let pics = m.images().count();
            let sub = match pics {
                0 => aurora_i18n::tr!("ops-toast-file").to_owned(),
                1 => aurora_i18n::tr!("ops-toast-picture").to_owned(),
                n => aurora_i18n::tr!("ops-toast-pictures", count = n.to_string()).to_owned(),
            };
            self.toasts.push_back(Toast {
                kind: ToastKind::Sent { manifest: m.id.clone() },
                head: aurora_i18n::tr!("ops-toast-sent").to_owned(),
                line: if m.caption.is_empty() {
                    m.id.clone()
                } else {
                    board::shorten(&m.caption, 70)
                },
                sub,
            });
        }
        seen.extend(ids);
    }

    /// `AURORA_DEMO_OPS=<state>`: puts the overlay in one of its states once
    /// the board and the outbox are read, for screenshots: `toast`, `sent`,
    /// `board`, `more`, `counts`, `settings`, `chat` or `viewer` (the badge
    /// alone without it). Returns false until it could.
    pub fn demo(&mut self, state: &str, cfg: &AurynOpsSettings, now: f64, out: &mut Vec<OpsAction>) -> bool {
        let Some(board) = self.board.clone() else { return false };
        if self.seen_out.is_none() {
            return false;
        }
        let dir = expand_home(&cfg.brain_dir).join("outbox");
        let first = board.needs_samuel.first().cloned();
        match state {
            "toast" => {
                if let Some(n) = first {
                    self.toasts.push_back(Toast {
                        head: aurora_i18n::tr!("ops-toast-needs-you").to_owned(),
                        line: board::shorten(&n.question, 70),
                        sub: aurora_i18n::tr!("ops-toast-tap-open", title = n.title.clone()).to_owned(),
                        kind: ToastKind::Need(n),
                    });
                }
            }
            "sent" => {
                if let Some(m) = self.outbox.last().cloned() {
                    self.seen_out.get_or_insert_with(HashSet::new).remove(&m.id);
                    let list = self.outbox.clone();
                    self.toast_outbox(&list);
                }
            }
            "board" | "more" | "counts" | "settings" => {
                self.open_board(now);
                self.expand.more = state == "more";
                self.expand.running = state == "counts";
                self.expand.waiting = state == "counts";
                self.expand.settings = state == "settings";
            }
            "chat" => {
                if let Some(n) = first {
                    out.push(OpsAction::AskAbout {
                        title: n.title,
                        question: n.question,
                    });
                }
            }
            "viewer" => self.open_viewer_at(None, &dir),
            "players" => {
                self.open_board(now);
                self.tab = Tab::Players;
            }
            // A greeting toast for the first on Today with an avatar, 8 m
            // away, and the tag they would wear.
            "greet" => {
                let Some(feed) = self.desk.feed.clone() else { return false };
                if let Some(f) = feed.today.iter().find_map(|i| i.avatar_key.as_deref().and_then(|k| feed.by_key(k))) {
                    self.desk.demo_tag = Some(f.stage_label.clone());
                    self.toast_greet(desk::Greet { who: f, near: Some(8.0) });
                }
            }
            other => log::warn!("AURORA_DEMO_OPS: unknown state {other}"),
        }
        true
    }

    /// "open in Claude" copied the session's id (no URL set).
    pub fn mark_copied(&mut self, session_id: &str, now: f64) {
        self.copied = Some((session_id.to_owned(), now));
    }

    fn open_board(&mut self, now: f64) {
        self.board_open = true;
        self.opened_at = now;
        self.toast = None;
    }

    fn open_viewer_at(&mut self, manifest: Option<&str>, dir: &Path) {
        let list = pictures(&self.outbox, dir);
        if list.is_empty() {
            return;
        }
        self.viewer.index = manifest
            .and_then(|id| list.iter().position(|(m, _, _)| m == id))
            .unwrap_or(list.len() - 1);
        self.viewer.open = true;
        self.viewer.zoom = 1.0;
        self.viewer.pan = Vec2::ZERO;
    }

    fn picture(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
        let (rx, tx) = self.picture_rx.get_or_insert_with(|| {
            let (tx, rx) = channel();
            (rx, tx)
        });
        while let Ok((p, img)) = rx.try_recv() {
            let pic = match img {
                Some(img) => Picture::Ready(ctx.load_texture(format!("auryn-ops:{}", p.display()), img, egui::TextureOptions::LINEAR)),
                None => Picture::Failed,
            };
            self.pictures.insert(p, pic);
        }
        match self.pictures.get(path) {
            Some(Picture::Ready(t)) => Some(t.clone()),
            Some(Picture::Failed | Picture::Loading) => None,
            None => {
                // A handful of textures at most: the history is short.
                if self.pictures.len() > 12 {
                    self.pictures.clear();
                }
                self.pictures.insert(path.to_owned(), Picture::Loading);
                let tx = tx.clone();
                let owned = path.to_owned();
                let ctx = ctx.clone();
                let spawned = std::thread::Builder::new().name("auryn-ops-picture".into()).spawn(move || {
                    let img = read_picture(&owned);
                    let _ = tx.send((owned, img));
                    ctx.request_repaint();
                });
                if spawned.is_err() {
                    self.pictures.insert(path.to_owned(), Picture::Failed);
                }
                None
            }
        }
    }
}

// ---------------------------------------------------------------- text

fn hdr_job(text: &str, color: Color32, ctx: &egui::Context, size: f32) -> LayoutJob {
    let family = crate::ui::fonts::semibold(ctx);
    let mut format = crate::ui::fonts::semibold_format(&family, size, color);
    format.extra_letter_spacing = size * 0.14;
    let mut job = LayoutJob::default();
    job.append(&text.to_uppercase(), 0.0, format);
    job
}

/// A letter-spaced header (the mockup's `.hdr`).
fn hdr(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let job = hdr_job(text, color, ui.ctx(), 11.0);
    ui.add(egui::Label::new(job).selectable(false))
}

fn text(ui: &mut egui::Ui, s: &str, size: f32, color: Color32) -> egui::Response {
    ui.add(
        egui::Label::new(egui::RichText::new(s).size(size).color(color))
            .wrap()
            .selectable(false),
    )
}

fn semibold(ui: &mut egui::Ui, s: &str, size: f32, color: Color32) -> egui::Response {
    let family = crate::ui::fonts::semibold(ui.ctx());
    let mut job = LayoutJob::default();
    job.wrap.max_width = ui.available_width();
    job.append(s, 0.0, crate::ui::fonts::semibold_format(&family, size, color));
    ui.add(egui::Label::new(job).selectable(false))
}

/// The mockup's `.btn`: a cyan (or pink) outlined chip.
fn chip(ui: &mut egui::Ui, label: &str, color: Color32, on: bool) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(12.0), color);
    let size = galley.size() + vec2(20.0, 12.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = alpha(color, if on || resp.hovered() { 0.18 } else { 0.06 });
    ui.painter().rect_filled(rect, 0.0, fill);
    ui.painter()
        .rect_stroke(rect, 0.0, Stroke::new(1.0, alpha(color, 0.5)), egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A square icon chip (the ⚙, ◀, ▶ of the mockup).
fn icon_chip(ui: &mut egui::Ui, icon: &str, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 26.0), Sense::click());
    let fill = alpha(CYAN, if resp.hovered() { 0.18 } else { 0.06 });
    ui.painter().rect_filled(rect, 0.0, fill);
    ui.painter()
        .rect_stroke(rect, 0.0, Stroke::new(1.0, alpha(CYAN, 0.5)), egui::StrokeKind::Inside);
    paint_icon(ui.painter(), icon, rect.center(), 15.0, CYAN);
    resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn paint_icon(painter: &egui::Painter, name: &str, center: Pos2, size: f32, tint: Color32) {
    if let Some(t) = crate::ui::icons::global(name) {
        painter.image(
            t.id(),
            Rect::from_center_size(center, Vec2::splat(size)),
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            tint,
        );
    }
}

/// The ✕ of a panel's top bar.
fn close_x(ui: &mut egui::Ui) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    let c = if resp.hovered() { TEXT } else { DIM };
    paint_icon(ui.painter(), "x", rect.center(), 14.0, c);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// A panel laid out first and given its glass after, behind the content.
fn panel<R>(ctx: &egui::Context, id: &str, pos: Pos2, width: f32, opacity: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> (R, Rect) {
    let out = egui::Area::new(egui::Id::unique(("auryn-ops", id)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .constrain(true)
        .show(ctx, |ui| {
            let bg = ui.painter().add(egui::Shape::Noop);
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
            let r = ui.vertical(|ui| add(ui)).inner;
            let rect = Rect::from_min_size(ui.min_rect().min, vec2(width, ui.min_rect().height()));
            ui.painter().set(bg, egui::Shape::Vec(look::glass_shapes(rect, opacity)));
            (r, rect)
        });
    out.inner
}

/// A section's inner margins (the mockup's `padding: 12px 14px`).
fn section<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 12)).show(ui, add).inner
}

fn rule_below(ui: &egui::Ui, strong: bool) {
    let r = ui.min_rect();
    look::rule(ui.painter(), r.left(), r.right(), ui.cursor().top(), strong);
}

// ---------------------------------------------------------------- placement

/// Where the badge sits: under the mini-map (the corner it was moved to
/// counts), or in the corner chosen.
fn badge_rect(ctx: &egui::Context, corner: OpsCorner) -> Rect {
    let work = crate::ui::layout::work_area(ctx);
    let size = look::BADGE;
    let top_left = match corner {
        OpsCorner::TopRight => {
            let map = ctx
                .memory(|m| m.area_rect(egui::Id::unique("minimap")))
                .filter(|r| r.right() > work.center().x)
                .unwrap_or_else(|| crate::ui::minimap::default_rect(work));
            pos2(map.right() - size.x - 8.0, map.bottom() + 12.0)
        }
        OpsCorner::TopLeft => pos2(work.left() + EDGE, work.top() + EDGE + 60.0),
        OpsCorner::BottomRight => pos2(work.right() - EDGE - size.x, work.bottom() - EDGE - size.y - 60.0),
        OpsCorner::BottomLeft => pos2(work.left() + EDGE, work.bottom() - EDGE - size.y - 60.0),
    };
    Rect::from_min_size(top_left, size)
}

fn on_right(corner: OpsCorner) -> bool {
    matches!(corner, OpsCorner::TopRight | OpsCorner::BottomRight)
}

fn on_top(corner: OpsCorner) -> bool {
    matches!(corner, OpsCorner::TopRight | OpsCorner::TopLeft)
}

// ---------------------------------------------------------------- the frame

/// Draws the overlay; returns what the app must do.
pub fn show(ctx: &egui::Context, st: &mut OpsState, cfg: &mut AurynOpsSettings, visible: bool) -> Vec<OpsAction> {
    let mut out = Vec::new();
    if !cfg.enabled {
        st.poller = None;
        return out;
    }
    st.feed(ctx, cfg);
    let now = ctx.input(|i| i.time);
    let key = cfg.hotkey_key();
    if let Some(key) = key
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, key))
    {
        if st.board_open {
            st.board_open = false;
        } else {
            st.open_board(now);
        }
    }
    if !visible {
        return out;
    }
    let opacity = cfg.opacity.clamp(0.3, 1.0);
    let dir = expand_home(&cfg.brain_dir).join("outbox");
    let badge = badge_rect(ctx, cfg.corner);

    // The next toast, unless the board is open (it shows the same).
    if st.toast.as_ref().is_some_and(|(t, at)| {
        let life = if matches!(t.kind, ToastKind::Greet { .. }) {
            GREET_SECONDS
        } else {
            TOAST_SECONDS
        };
        now - at > life
    }) {
        st.toast = None;
    }
    if st.toast.is_none()
        && !st.board_open
        && let Some(t) = st.toasts.pop_front()
    {
        st.toast = Some((t, now));
        out.push(OpsAction::Chime);
    }
    if st.board_open {
        st.toasts.clear();
    }

    draw_tags(ctx, st, opacity);
    if st.board_open {
        draw_board(ctx, st, cfg, badge, opacity, now, &mut out);
        draw_ticker(ctx, st, opacity, now);
    } else {
        draw_badge(ctx, st, badge, opacity, now);
        draw_toast(ctx, st, cfg, badge, opacity, now, &dir, &mut out);
    }
    if st.viewer.open {
        draw_viewer(ctx, st, opacity, &dir);
    }
    // The ring turns and the pulses breathe: a frame every 33 ms is plenty.
    ctx.request_repaint_after(Duration::from_millis(33));
    out
}

fn draw_badge(ctx: &egui::Context, st: &mut OpsState, rect: Rect, opacity: f32, now: f64) {
    let needs = st.board.as_ref().map_or(0, |b| b.needs_samuel.len());
    let resp = egui::Area::new(egui::Id::unique(("auryn-ops", "badge")))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(rect.size(), Sense::click());
            let painter = ui.painter();
            let hex_box = Rect::from_min_size(r.min, vec2(84.0, 92.0));
            let hex = look::hexagon(hex_box);
            let pulse = if needs > 0 { look::pulse(now, 1.6) } else { 0.0 };
            // Face, wide faint stroke, then the line (pink at the pulse's top).
            painter.add(egui::Shape::convex_polygon(
                hex.clone(),
                alpha(look::NAVY_BADGE, opacity),
                Stroke::NONE,
            ));
            painter.add(egui::Shape::closed_line(hex.clone(), Stroke::new(5.0, alpha(CYAN, 0.25 * opacity))));
            if pulse > 0.0 {
                painter.add(egui::Shape::closed_line(
                    hex.clone(),
                    Stroke::new(10.0, alpha(PINK, 0.22 * pulse * opacity)),
                ));
            }
            let line = lerp_color(CYAN, PINK, pulse);
            painter.add(egui::Shape::closed_line(hex, Stroke::new(1.4, alpha(line, opacity))));
            // The ring: r 25, dashes 30 9 6 9, a turn in 14 s.
            let center = pos2(hex_box.left() + 42.0, hex_box.top() + 46.0);
            let turn = ((now / 14.0).fract() as f32) * std::f32::consts::TAU;
            dashed_ring(
                painter,
                center,
                25.0,
                turn,
                &[30.0, 9.0, 6.0, 9.0],
                Stroke::new(2.0, alpha(CYAN, 0.8 * opacity)),
            );
            // The number.
            let label = if st.board.is_some() {
                board::badge_count(needs)
            } else {
                "–".to_owned()
            };
            let color = if st.board.is_some() { PINK } else { DIM };
            let family = crate::ui::fonts::semibold(ui.ctx());
            let mut job = LayoutJob::default();
            job.append(&label, 0.0, crate::ui::fonts::semibold_format(&family, 24.0, alpha(color, opacity)));
            let galley = ui.painter().layout_job(job);
            ui.painter().galley(center - galley.size() / 2.0, galley, color);
            // The tag on its plate.
            let plate = Rect::from_center_size(pos2(center.x, r.top() + 101.0), vec2(56.0, 14.0));
            ui.painter().rect_filled(plate, 0.0, alpha(look::NAVY_PLATE, opacity));
            let galley = ui.painter().layout_job(hdr_job("AURYN", alpha(CYAN, opacity), ui.ctx(), 9.5));
            ui.painter()
                .galley(plate.center() - galley.size() / 2.0 + vec2(1.0, 0.0), galley, CYAN);
            resp
        })
        .inner;
    let tip = match (&st.board_error, &st.board) {
        (Some(e), None) => aurora_i18n::tr!("ops-badge-no-board", error = e.clone()).to_owned(),
        _ => aurora_i18n::tr!("ops-badge-tip", count = needs.to_string()).to_owned(),
    };
    let resp = resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        st.open_board(now);
    }
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// A dashed circle, the dash lengths in points along it, turned by `turn`.
fn dashed_ring(painter: &egui::Painter, c: Pos2, r: f32, turn: f32, dashes: &[f32], stroke: Stroke) {
    let circumference = std::f32::consts::TAU * r;
    let mut at = 0.0;
    let mut i = 0;
    while at < circumference {
        let len = dashes[i % dashes.len()].min(circumference - at);
        if i % 2 == 0 {
            let steps = (len / 3.0).ceil().max(2.0) as usize;
            let pts: Vec<Pos2> = (0..=steps)
                .map(|k| {
                    let a = turn + (at + len * k as f32 / steps as f32) / r;
                    c + vec2(a.cos(), a.sin()) * r
                })
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
        }
        at += len;
        i += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_toast(
    ctx: &egui::Context,
    st: &mut OpsState,
    cfg: &AurynOpsSettings,
    badge: Rect,
    opacity: f32,
    now: f64,
    dir: &Path,
    out: &mut Vec<OpsAction>,
) {
    let Some((toast, at)) = &st.toast else { return };
    // Slides in from 30 px over 0.35 s.
    let t = (((now - at) / 0.35).min(1.0)) as f32;
    let ease = 1.0 - (1.0 - t).powi(3);
    let slide = 30.0 * (1.0 - ease);
    let pos = if on_right(cfg.corner) {
        pos2(badge.left() - 12.0 - TOAST_W + slide, badge.top() + 14.0)
    } else {
        pos2(badge.right() + 12.0 - slide, badge.top() + 14.0)
    };
    let (head, line, sub) = (toast.head.clone(), toast.line.clone(), toast.sub.clone());
    let greet = matches!(toast.kind, ToastKind::Greet { .. });
    let mut hello = false;
    let mut later = false;
    let (clicked, _) = panel(ctx, "toast", pos, TOAST_W, opacity * ease, |ui| {
        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: 14,
                right: 14,
                top: 11,
                bottom: 12,
            })
            .show(ui, |ui| {
                ui.set_width(TOAST_W - 28.0);
                hdr(ui, &head, PINK);
                ui.add_space(6.0);
                text(ui, &line, 14.0, TEXT);
                ui.add_space(4.0);
                text(ui, &sub, 12.0, DIM);
                if greet {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        hello = chip(ui, aurora_i18n::tr!("ops-greet-hello"), PINK, true)
                            .on_hover_text(aurora_i18n::tr!("ops-greet-hello-tip"))
                            .clicked();
                        later = chip(ui, aurora_i18n::tr!("ops-greet-later"), DIM, false).clicked();
                    });
                }
            });
        // A greeting has its own buttons: a stray click must not draft.
        !greet
            && ui
                .interact(ui.min_rect(), egui::Id::unique(("auryn-ops", "toast-click")), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
    });
    if later {
        st.toast = None;
        return;
    }
    if hello
        && let Some((
            Toast {
                kind: ToastKind::Greet { request },
                ..
            },
            _,
        )) = st.toast.take()
    {
        out.push(OpsAction::DraftIm { request });
        return;
    }
    if clicked && let Some((toast, _)) = st.toast.take() {
        match toast.kind {
            ToastKind::Need(n) => out.push(OpsAction::AskAbout {
                title: n.title,
                question: n.question,
            }),
            ToastKind::Needs => st.open_board(now),
            ToastKind::Sent { manifest } => st.open_viewer_at(Some(&manifest), dir),
            ToastKind::Greet { .. } => {}
        }
    }
}

/// DESK · <stage> · N m, over each Desk player near him: under the windows,
/// above the world, and only the stage, never who they are on the Desk.
fn draw_tags(ctx: &egui::Context, st: &OpsState, opacity: f32) {
    let demo = st.desk.demo_tag.as_ref().map(|stage| Tag {
        at: ctx.content_rect().center(),
        stage: stage.clone(),
        metres: 8.0,
    });
    if st.desk.tags.is_empty() && demo.is_none() {
        return;
    }
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::unique("auryn-ops-tags")));
    for tag in st.desk.tags.iter().chain(demo.as_ref()) {
        let label = format!(
            "{} · {} · {} m",
            aurora_i18n::tr!("ops-desk-tag"),
            tag.stage.to_uppercase(),
            tag.metres.round() as i64
        );
        let g = painter.layout_job(hdr_job(&label, alpha(CYAN, opacity), ctx, 10.0));
        let size = g.size() + vec2(14.0, 8.0);
        // Above the name tag: its anchor is the head, the name sits on it.
        let rect = Rect::from_center_size(tag.at - vec2(0.0, 30.0), size);
        painter.rect_filled(rect, 3.0, alpha(look::NAVY_PLATE, 0.85 * opacity));
        painter.rect_stroke(rect, 3.0, Stroke::new(1.0, alpha(CYAN, 0.8 * opacity)), egui::StrokeKind::Inside);
        painter.galley(rect.center() - g.size() / 2.0, g, CYAN);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_board(
    ctx: &egui::Context,
    st: &mut OpsState,
    cfg: &mut AurynOpsSettings,
    badge: Rect,
    opacity: f32,
    now: f64,
    out: &mut Vec<OpsAction>,
) {
    // Fades and slides in over 0.3 s, from the badge's place.
    let t = (((now - st.opened_at) / 0.3).min(1.0)) as f32;
    let ease = 1.0 - (1.0 - t).powi(3);
    let width = if st.tab == Tab::Players { PLAYERS_W } else { BOARD_W };
    let x = if on_right(cfg.corner) {
        badge.right() - width + 20.0 * (1.0 - ease)
    } else {
        badge.left() - 20.0 * (1.0 - ease)
    };
    let top = if on_top(cfg.corner) {
        badge.top() - 4.0
    } else {
        badge.bottom() - 520.0
    };
    let mut close = false;
    let dir = expand_home(&cfg.brain_dir).join("outbox");
    let board = st.board.clone().unwrap_or_default();
    let age = st.board_time.and_then(|t| SystemTime::now().duration_since(t).ok());
    let mut open_viewer = false;
    panel(ctx, "board", pos2(x, top.max(0.0)), width, opacity * ease, |ui| {
        // Top bar.
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                hdr(ui, "AURYN // OPS", CYAN);
                if cfg.desk_enabled {
                    let players = st.desk.feed.as_ref().map_or(0, |f| f.today.len());
                    if tab_chip(ui, aurora_i18n::tr!("ops-tab-board"), st.tab == Tab::Board).clicked() {
                        st.tab = Tab::Board;
                    }
                    let label = aurora_i18n::tr!("ops-tab-players", count = players.to_string());
                    if tab_chip(ui, &label, st.tab == Tab::Players).clicked() {
                        st.tab = Tab::Players;
                        if let Some(c) = &st.desk.client {
                            c.refresh();
                        }
                    }
                } else {
                    st.tab = Tab::Board;
                }
                if st.tab == Tab::Board {
                    text(ui, &updated(age, st.board_error.as_deref()), 11.0, DIM);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = close_x(ui);
                });
            });
        });
        rule_below(ui, true);

        if st.tab == Tab::Players {
            draw_players(ui, st, now, out);
            rule_below(ui, false);
        } else {
            // Focus.
            if let Some(f) = &board.focus {
                section(ui, |ui| {
                    hdr(ui, aurora_i18n::tr!("ops-focus"), CYAN);
                    ui.add_space(7.0);
                    semibold(ui, &f.project, 17.0, TEXT);
                    if !f.steps.is_empty() {
                        ui.add_space(9.0);
                        step_bar(ui, &f.steps, now);
                    }
                    ui.add_space(4.0);
                    if let Some((i, n, label)) = f.current() {
                        let done: Vec<&str> = f.steps.iter().filter(|s| s.done).map(|s| s.label.as_str()).collect();
                        let next: Vec<&str> = f.steps.iter().skip(i + 1).filter(|s| !s.done).map(|s| s.label.as_str()).collect();
                        let mut job = LayoutJob::default();
                        job.wrap.max_width = ui.available_width();
                        let family = crate::ui::fonts::semibold(ui.ctx());
                        let step = aurora_i18n::tr!("ops-step", n = (i + 1).to_string(), of = n.to_string(), label = label.to_owned());
                        job.append(&step, 0.0, crate::ui::fonts::semibold_format(&family, 12.5, TEXT));
                        let mut rest = String::new();
                        if !done.is_empty() {
                            rest.push(' ');
                            rest.push_str(&aurora_i18n::tr!("ops-step-done", list = done.join(" · ")));
                        }
                        if !next.is_empty() {
                            rest.push(' ');
                            rest.push_str(&aurora_i18n::tr!("ops-step-next", list = next.join(" · ")));
                        }
                        job.append(&rest, 0.0, egui::TextFormat::simple(FontId::proportional(12.5), DIM));
                        ui.add(egui::Label::new(job).selectable(false));
                        ui.add_space(4.0);
                    }
                    if !f.where_you_left_off.is_empty() {
                        text(
                            ui,
                            &aurora_i18n::tr!("ops-left-off", text = f.where_you_left_off.clone()),
                            12.5,
                            DIM,
                        );
                    }
                });
                rule_below(ui, false);
            }

            // Needs you.
            section(ui, |ui| {
                hdr(ui, aurora_i18n::tr!("ops-needs-you"), PINK);
                if board.needs_samuel.is_empty() {
                    ui.add_space(8.0);
                    text(ui, aurora_i18n::tr!("ops-needs-none"), 12.5, DIM);
                }
                for n in board.needs_samuel.iter().take(TOP_NEEDS) {
                    ui.add_space(8.0);
                    let copied = st.copied.as_ref().is_some_and(|(id, at)| *id == n.session_id && now - at < 2.5);
                    need_row(ui, n, copied, now, out);
                }
                let more = board.needs_samuel.len().saturating_sub(TOP_NEEDS);
                if more > 0 {
                    ui.add_space(8.0);
                    let label = if st.expand.more {
                        aurora_i18n::tr!("ops-fewer").to_owned()
                    } else {
                        aurora_i18n::tr!("ops-more", count = more.to_string()).to_owned()
                    };
                    if link(ui, &label, CYAN, 12.0).clicked() {
                        st.expand.more = !st.expand.more;
                    }
                    if st.expand.more {
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("auryn-ops-more")
                            .max_height(220.0)
                            .show(ui, |ui| {
                                for n in board.needs_samuel.iter().skip(TOP_NEEDS) {
                                    let line = format!("{}: {}", n.title, board::shorten(&n.question, 110));
                                    if list_row(ui, &line, true).clicked() {
                                        out.push(OpsAction::AskAbout {
                                            title: n.title.clone(),
                                            question: n.question.clone(),
                                        });
                                    }
                                }
                            });
                    }
                }
            });
            rule_below(ui, false);

            // Counts.
            section(ui, |ui| {
                let running = board.bucket("running");
                let waiting = board.bucket("waiting");
                let shipped = board.bucket("shipped");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let w = (ui.available_width() - 20.0) / 3.0;
                    if count_box(ui, w, running.len(), aurora_i18n::tr!("ops-running"), st.expand.running).clicked() {
                        st.expand.running = !st.expand.running;
                    }
                    if count_box(ui, w, waiting.len(), aurora_i18n::tr!("ops-waiting"), st.expand.waiting).clicked() {
                        st.expand.waiting = !st.expand.waiting;
                    }
                    if count_box(ui, w, shipped.len(), aurora_i18n::tr!("ops-shipped"), st.expand.shipped).clicked() {
                        st.expand.shipped = !st.expand.shipped;
                    }
                });
                for (on, items) in [
                    (st.expand.running, &running),
                    (st.expand.waiting, &waiting),
                    (st.expand.shipped, &shipped),
                ] {
                    if !on {
                        continue;
                    }
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("auryn-ops-list", items.as_ptr() as usize))
                        .max_height(180.0)
                        .show(ui, |ui| {
                            for item in items.iter() {
                                let detail = item
                                    .next_step
                                    .as_deref()
                                    .filter(|s| !s.is_empty())
                                    .or(item.waiting_on.as_deref().filter(|w| !w.is_empty() && *w != "none"))
                                    .unwrap_or(item.state.as_str());
                                let line = if detail.is_empty() {
                                    item.title.clone()
                                } else {
                                    format!("{} · {detail}", item.title)
                                };
                                list_row(ui, &board::shorten(&line, 120), false);
                            }
                        });
                }
            });
            rule_below(ui, false);
        }

        // Buttons.
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.horizontal(|ui| {
                if chip(ui, &aurora_i18n::tr!("ops-talk-to", agent = cfg.agent_name.clone()), CYAN, false).clicked() {
                    out.push(OpsAction::TalkTo(cfg.agent_name.clone()));
                }
                let files = aurora_i18n::tr!("ops-files", agent = cfg.agent_name.clone());
                if chip(ui, &files, CYAN, st.viewer.open).clicked() {
                    open_viewer = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_chip(ui, "settings-filled", aurora_i18n::tr!("ops-settings")).clicked() {
                        st.expand.settings = !st.expand.settings;
                    }
                });
            });
            if st.expand.settings {
                ui.add_space(10.0);
                settings_rows(ui, cfg);
            }
        });
    });
    if open_viewer {
        if st.viewer.open {
            st.viewer.open = false;
        } else {
            st.open_viewer_at(None, &dir);
        }
    }
    if close {
        st.board_open = false;
    }
}

/// What a write did, in a line under the list.
fn desk_done_line(action: &str, name: &str) -> String {
    let name = name.to_owned();
    match action {
        "done" => aurora_i18n::tr!("ops-desk-did-done", name = name),
        "snooze" => aurora_i18n::tr!("ops-desk-did-snooze", name = name),
        _ => aurora_i18n::tr!("ops-desk-did", name = name),
    }
    .to_owned()
}

/// BOARD | PLAYERS in the top bar.
fn tab_chip(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let color = if on { CYAN } else { DIM };
    let galley = ui.painter().layout_job(hdr_job(label, color, ui.ctx(), 11.0));
    let size = galley.size() + vec2(8.0, 8.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    if on {
        ui.painter()
            .hline(rect.left() + 3.0..=rect.right() - 3.0, rect.bottom(), Stroke::new(1.5, CYAN));
    } else if resp.hovered() {
        ui.painter().hline(
            rect.left() + 3.0..=rect.right() - 3.0,
            rect.bottom(),
            Stroke::new(1.0, alpha(CYAN, 0.4)),
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The pill's words and colour (the concept: NEW cyan, NO-SHOW crimson,
/// QUIET amber, TICKET violet, a stage green).
fn pill_look(p: &desk::Pill) -> (String, Color32) {
    match p {
        desk::Pill::Ticket => (aurora_i18n::tr!("ops-pill-ticket").to_owned(), look::VIOLET),
        desk::Pill::Overdue => (aurora_i18n::tr!("ops-pill-overdue").to_owned(), PINK),
        desk::Pill::NoShow => (aurora_i18n::tr!("ops-pill-no-show").to_owned(), look::CRIMSON),
        desk::Pill::Quiet(d) => (aurora_i18n::tr!("ops-pill-quiet", days = d.to_string()).to_owned(), look::AMBER),
        desk::Pill::New => (aurora_i18n::tr!("ops-pill-new").to_owned(), CYAN),
        desk::Pill::Stage(s) => (s.to_uppercase(), look::GREEN),
    }
}

fn pill_chip(ui: &mut egui::Ui, label: &str, color: Color32) {
    let g = ui.painter().layout_job(hdr_job(label, color, ui.ctx(), 10.0));
    let (rect, _) = ui.allocate_exact_size(g.size() + vec2(14.0, 8.0), Sense::hover());
    ui.painter().rect_filled(rect, 3.0, alpha(color, 0.16));
    ui.painter()
        .rect_stroke(rect, 3.0, Stroke::new(1.0, alpha(color, 0.7)), egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, color);
}

/// PLAYERS · TODAY: the Welcome Desk's Today list, as the website ranks it.
fn draw_players(ui: &mut egui::Ui, st: &mut OpsState, now: f64, out: &mut Vec<OpsAction>) {
    let mut posts: Vec<desk::Post> = Vec::new();
    section(ui, |ui| {
        let feed = st.desk.feed.clone();
        let count = feed.as_ref().map_or(0, |f| f.today.len());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            hdr(ui, &aurora_i18n::tr!("ops-players-today", count = count.to_string()), PINK);
            let age = st.desk.time.and_then(|t| SystemTime::now().duration_since(t).ok());
            let when = match &st.desk.error {
                Some(_) if feed.is_some() => aurora_i18n::tr!("ops-desk-stale").to_owned(),
                _ => updated(age, None),
            };
            text(ui, &when, 11.0, DIM);
        });
        if let Some(e) = &st.desk.error {
            ui.add_space(6.0);
            text(ui, &aurora_i18n::tr!("ops-desk-error", reason = e.clone()), 12.0, PINK_SOFT);
        }
        let Some(feed) = feed else {
            if st.desk.error.is_none() {
                ui.add_space(8.0);
                text(ui, aurora_i18n::tr!("ops-desk-reading"), 12.5, DIM);
            }
            return;
        };
        if !feed.reached_game {
            ui.add_space(6.0);
            text(ui, aurora_i18n::tr!("ops-desk-no-game"), 11.5, DIM);
        }
        if feed.today.is_empty() {
            ui.add_space(8.0);
            text(ui, aurora_i18n::tr!("ops-desk-none"), 12.5, DIM);
        }
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .id_salt("auryn-ops-players")
            .max_height(430.0)
            .show(ui, |ui| {
                for item in &feed.today {
                    let busy = st.desk.pending.contains(&item.reference);
                    player_row(ui, item, busy, &mut posts, out);
                }
            });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            paint_flower(ui);
            text(ui, aurora_i18n::tr!("ops-players-sorted"), 11.5, DIM);
        });
        if let Some((line, ok, at)) = &st.desk.status
            && now - at < 6.0
        {
            ui.add_space(6.0);
            text(ui, line, 12.0, if *ok { CYAN } else { PINK_SOFT });
        }
    });
    for p in posts {
        st.desk_post(p);
    }
}

/// A small pink mark before the footer, the concept's blossom.
fn paint_flower(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(12.0, 14.0), Sense::hover());
    let c = r.center();
    for k in 0..5 {
        let a = k as f32 * std::f32::consts::TAU / 5.0 - std::f32::consts::FRAC_PI_2;
        ui.painter().circle_filled(c + vec2(a.cos(), a.sin()) * 3.2, 2.4, alpha(PINK, 0.85));
    }
    ui.painter().circle_filled(c, 1.6, look::PINK_SOFT);
}

fn player_row(ui: &mut egui::Ui, item: &desk::Item, busy: bool, posts: &mut Vec<desk::Post>, out: &mut Vec<OpsAction>) {
    let width = ui.available_width();
    let top = ui.cursor().top();
    look::rule(ui.painter(), ui.min_rect().left(), ui.min_rect().left() + width, top, false);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.x = 6.0;
        let buttons = 3.0 * 32.0;
        let (label, color) = pill_look(&desk::pill(item));
        let pill_w = ui.painter().layout_job(hdr_job(&label, color, ui.ctx(), 10.0)).size().x + 14.0;
        let left_w = (width - buttons - pill_w - 24.0).max(120.0);
        ui.allocate_ui_with_layout(vec2(left_w, 36.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(left_w);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                semibold(ui, &board::shorten(&item.name, 32), 14.5, TEXT);
                if item.here {
                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, look::GREEN);
                }
            });
            let mut job = LayoutJob::simple(desk::sub_line(item), FontId::proportional(11.5), DIM, left_w);
            job.wrap.max_rows = 2;
            job.wrap.overflow_character = Some('…');
            ui.add(egui::Label::new(job).selectable(false));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let check_tip = if item.next_action.is_some() {
                aurora_i18n::tr!("ops-player-done-tip")
            } else {
                aurora_i18n::tr!("ops-player-snooze-tip")
            };
            let check = icon_chip(ui, if busy { "clock" } else { "check" }, check_tip);
            if check.clicked() && !busy {
                posts.push(if item.next_action.is_some() {
                    desk::Post::new("done", item)
                } else {
                    desk::Post::new("snooze", item).with("until", day_after(1))
                });
            }
            check.context_menu(|ui| {
                if item.next_action.is_some() && ui.button(aurora_i18n::tr!("ops-player-done")).clicked() {
                    posts.push(desk::Post::new("done", item));
                    ui.close();
                }
                for (days, label) in [
                    (1, aurora_i18n::tr!("ops-snooze-1")),
                    (3, aurora_i18n::tr!("ops-snooze-3")),
                    (7, aurora_i18n::tr!("ops-snooze-7")),
                ] {
                    if ui.button(label).clicked() {
                        posts.push(desk::Post::new("snooze", item).with("until", day_after(days)));
                        ui.close();
                    }
                }
            });
            if icon_chip(ui, "message-circle-filled", aurora_i18n::tr!("ops-player-draft-tip")).clicked() {
                let why = item.reasons.first().map_or("", |r| r.text.as_str());
                out.push(OpsAction::DraftIm {
                    request: desk::draft_request(&item.name, &item.stage_label, why, item.next_action.as_deref()),
                });
            }
            let tp = ui.add_enabled_ui(item.avatar_key.is_some(), |ui| {
                icon_chip(ui, "map-pin-filled", aurora_i18n::tr!("ops-player-teleport-tip"))
            });
            if tp.inner.clicked()
                && let Some(k) = &item.avatar_key
            {
                out.push(OpsAction::OfferTeleport { avatar_key: k.clone() });
            }
            pill_chip(ui, &label, color);
        });
    });
    ui.add_space(8.0);
}

/// The UTC day `n` days from today, as the Desk writes days.
fn day_after(n: u64) -> String {
    let secs = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()) + n * 86_400;
    let days = (secs / 86_400) as i64;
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
    format!("{y:04}-{m:02}-{d:02}")
}

fn updated(age: Option<Duration>, error: Option<&str>) -> String {
    if error.is_some() {
        return aurora_i18n::tr!("ops-updated-error").to_owned();
    }
    match age.map(|d| d.as_secs()) {
        None => aurora_i18n::tr!("ops-updated-never").to_owned(),
        Some(s) if s < 60 => aurora_i18n::tr!("ops-updated-now").to_owned(),
        Some(s) if s < 3600 => aurora_i18n::tr!("ops-updated-min", minutes = (s / 60).to_string()).to_owned(),
        Some(s) => aurora_i18n::tr!("ops-updated-hours", hours = (s / 3600).to_string()).to_owned(),
    }
}

fn step_bar(ui: &mut egui::Ui, steps: &[board::Step], now: f64) {
    let current = steps.iter().position(|s| !s.done);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    let n = steps.len() as f32;
    let gap = 4.0;
    let w = (rect.width() - gap * (n - 1.0)) / n;
    let blink = 1.0 - 0.65 * look::pulse(now, 1.6);
    for (i, s) in steps.iter().enumerate() {
        let r = Rect::from_min_size(pos2(rect.left() + i as f32 * (w + gap), rect.top()), vec2(w, rect.height()));
        let color = if s.done {
            CYAN
        } else if Some(i) == current {
            alpha(PINK, blink)
        } else {
            alpha(CYAN, 0.12)
        };
        ui.painter()
            .add(egui::Shape::convex_polygon(look::step_shape(r), color, Stroke::NONE));
    }
}

fn need_row(ui: &mut egui::Ui, n: &Need, copied: bool, now: f64, out: &mut Vec<OpsAction>) {
    let width = ui.available_width();
    let bg = ui.painter().add(egui::Shape::Noop);
    let mut open_session = false;
    let inner = egui::Frame::NONE
        .inner_margin(egui::Margin {
            left: 12,
            right: 10,
            top: 9,
            bottom: 9,
        })
        .show(ui, |ui| {
            ui.set_width(width - 22.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (dot, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                let a = 1.0 - 0.65 * look::pulse(now, 1.6);
                let c = pos2(dot.center().x, dot.top() + 9.0);
                ui.painter().circle_filled(c, 7.0, alpha(PINK, 0.18 * a));
                ui.painter().circle_filled(c, 4.0, alpha(PINK, a));
                ui.vertical(|ui| {
                    text(ui, &board::shorten(&n.question, 110), 13.0, TEXT);
                    if let Some(why) = n.reason() {
                        ui.add_space(3.0);
                        let mut job = LayoutJob::simple(why, FontId::proportional(11.0), PINK_SOFT, ui.available_width());
                        job.wrap.max_rows = 3;
                        job.wrap.break_anywhere = false;
                        job.wrap.overflow_character = Some('…');
                        ui.add(egui::Label::new(job).selectable(false));
                    }
                    ui.add_space(3.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        text(ui, &format!("{} ·", n.title), 11.0, DIM);
                        if copied {
                            text(
                                ui,
                                &aurora_i18n::tr!("ops-session-copied", title = board::shorten(&n.title, 40)),
                                11.0,
                                CYAN,
                            );
                        } else if link(ui, aurora_i18n::tr!("ops-open-in-claude"), DIM, 11.0).clicked() {
                            open_session = true;
                        }
                    });
                });
            });
        });
    let rect = inner.response.rect;
    let resp = ui.interact(rect, ui.make_persistent_id(("need", &n.session_id, &n.question)), Sense::click());
    let fill = alpha(PINK, if resp.hovered() { 0.16 } else { 0.07 });
    ui.painter().set(
        bg,
        egui::Shape::Vec(vec![
            egui::Shape::rect_filled(rect, 0.0, fill),
            egui::Shape::line_segment([rect.left_top(), rect.left_bottom()], Stroke::new(2.0, PINK)),
        ]),
    );
    if open_session {
        out.push(OpsAction::OpenSession {
            session_id: n.session_id.clone(),
            title: n.title.clone(),
        });
    } else if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        out.push(OpsAction::AskAbout {
            title: n.title.clone(),
            question: n.question.clone(),
        });
    }
}

/// An underlined text link.
fn link(ui: &mut egui::Ui, s: &str, color: Color32, size: f32) -> egui::Response {
    let mut job = LayoutJob::default();
    let mut f = egui::TextFormat::simple(FontId::proportional(size), color);
    f.underline = Stroke::new(1.0, alpha(color, 0.7));
    job.append(s, 0.0, f);
    ui.add(egui::Label::new(job).selectable(false).sense(Sense::click()))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A line of an expanded list, under a dashed rule.
fn list_row(ui: &mut egui::Ui, s: &str, clickable: bool) -> egui::Response {
    let top = ui.cursor().top();
    let left = ui.min_rect().left();
    let right = left + ui.available_width();
    let mut x = left;
    while x < right {
        ui.painter()
            .hline(x..=(x + 3.0).min(right), top, Stroke::new(1.0, alpha(CYAN, 0.15)));
        x += 6.0;
    }
    ui.add_space(5.0);
    let resp = ui.add(
        egui::Label::new(egui::RichText::new(s).size(12.5).color(LIST))
            .wrap()
            .selectable(false)
            .sense(if clickable { Sense::click() } else { Sense::hover() }),
    );
    ui.add_space(5.0);
    if clickable {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn count_box(ui: &mut egui::Ui, w: f32, n: usize, label: &str, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 52.0), Sense::click());
    let fill = alpha(CYAN, if on || resp.hovered() { 0.14 } else { 0.06 });
    ui.painter().rect_filled(rect, 0.0, fill);
    let family = crate::ui::fonts::semibold(ui.ctx());
    let mut job = LayoutJob::default();
    job.append(&n.to_string(), 0.0, crate::ui::fonts::semibold_format(&family, 22.0, CYAN));
    let g = ui.painter().layout_job(job);
    ui.painter().galley(rect.min + vec2(10.0, 6.0), g, CYAN);
    let g = ui.painter().layout_job(hdr_job(label, DIM, ui.ctx(), 10.0));
    ui.painter()
        .galley(pos2(rect.left() + 10.0, rect.bottom() - 8.0 - g.size().y), g, DIM);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn settings_rows(ui: &mut egui::Ui, cfg: &mut AurynOpsSettings) {
    let row = |ui: &mut egui::Ui, label: &str, add: &mut dyn FnMut(&mut egui::Ui)| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui(vec2(78.0, 26.0), |ui| text(ui, label, 12.0, DIM));
            add(ui);
        });
        ui.add_space(6.0);
    };
    row(ui, aurora_i18n::tr!("ops-set-corner"), &mut |ui| {
        for (c, label) in [
            (OpsCorner::TopRight, aurora_i18n::tr!("ops-corner-tr")),
            (OpsCorner::TopLeft, aurora_i18n::tr!("ops-corner-tl")),
            (OpsCorner::BottomRight, aurora_i18n::tr!("ops-corner-br")),
            (OpsCorner::BottomLeft, aurora_i18n::tr!("ops-corner-bl")),
        ] {
            if chip(ui, label, CYAN, cfg.corner == c).clicked() {
                cfg.corner = c;
            }
        }
    });
    row(ui, aurora_i18n::tr!("ops-set-opacity"), &mut |ui| {
        ui.add(egui::Slider::new(&mut cfg.opacity, 0.3..=1.0).show_value(false));
    });
    row(ui, aurora_i18n::tr!("ops-set-chime"), &mut |ui| {
        let label = if cfg.chime {
            aurora_i18n::tr!("ops-on")
        } else {
            aurora_i18n::tr!("ops-off")
        };
        if chip(ui, label, CYAN, cfg.chime).clicked() {
            cfg.chime = !cfg.chime;
        }
    });
    row(ui, aurora_i18n::tr!("ops-set-eyepiece"), &mut |ui| {
        let label = if cfg.eyepiece_voice {
            aurora_i18n::tr!("ops-on")
        } else {
            aurora_i18n::tr!("ops-off")
        };
        if chip(ui, label, CYAN, cfg.eyepiece_voice).clicked() {
            cfg.eyepiece_voice = !cfg.eyepiece_voice;
        }
    });
    row(ui, aurora_i18n::tr!("ops-set-desk-toasts"), &mut |ui| {
        let label = if cfg.desk_toasts {
            aurora_i18n::tr!("ops-on")
        } else {
            aurora_i18n::tr!("ops-off")
        };
        if chip(ui, label, CYAN, cfg.desk_toasts).clicked() {
            cfg.desk_toasts = !cfg.desk_toasts;
        }
    });
    row(ui, aurora_i18n::tr!("ops-set-hotkey"), &mut |ui| {
        let prefix = if cfg!(target_os = "macos") { "Cmd+Shift+" } else { "Ctrl+Shift+" };
        for k in ["B", "J", "K"] {
            if chip(ui, &format!("{prefix}{k}"), CYAN, cfg.hotkey == k).clicked() {
                cfg.hotkey = k.to_owned();
            }
        }
        if chip(ui, aurora_i18n::tr!("ops-off"), CYAN, cfg.hotkey.is_empty()).clicked() {
            cfg.hotkey.clear();
        }
    });
}

fn draw_ticker(ctx: &egui::Context, st: &OpsState, opacity: f32, now: f64) {
    let Some(board) = &st.board else { return };
    let line = board.ticker();
    if line.is_empty() {
        return;
    }
    let t = (((now - st.opened_at) / 0.3).min(1.0)) as f32;
    let work = crate::ui::layout::work_area(ctx);
    let rect = Rect::from_center_size(pos2(work.center().x, work.bottom() - 62.0 - TICKER.y / 2.0), TICKER);
    egui::Area::new(egui::Id::unique(("auryn-ops", "ticker")))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .interactable(false)
        .show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(rect.size(), Sense::hover());
            let o = opacity * t;
            for s in look::glass_shapes(r, o) {
                ui.painter().add(s);
            }
            let head = ui.painter().layout_job(hdr_job("LIVE", alpha(CYAN, o), ui.ctx(), 11.0));
            let head_w = head.size().x;
            ui.painter()
                .galley(pos2(r.left() + 14.0, r.center().y - head.size().y / 2.0), head, CYAN);
            let lane = Rect::from_min_max(pos2(r.left() + 14.0 + head_w + 12.0, r.top()), pos2(r.right() - 14.0, r.bottom()));
            let g = ui.painter().layout_no_wrap(line, FontId::proportional(12.5), alpha(LIST, o));
            // From 40 % into the lane to all the way out, in 28 s.
            let from = lane.left() + lane.width() * 0.4;
            let to = lane.left() - g.size().x;
            // The scroll starts with the line's beginning when the board opens.
            let x = from + (to - from) * (((now - st.opened_at) / 28.0).fract() as f32);
            ui.painter()
                .with_clip_rect(lane)
                .galley(pos2(x, lane.center().y - g.size().y / 2.0), g, LIST);
            // Words fade out at the lane's left edge instead of being cut.
            let fade = Rect::from_min_max(lane.left_top(), pos2(lane.left() + 36.0, lane.bottom()));
            let solid = alpha(look::NAVY, o);
            let clear = alpha(look::NAVY, 0.0);
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(fade.left_top(), solid);
            mesh.colored_vertex(fade.right_top(), clear);
            mesh.colored_vertex(fade.right_bottom(), clear);
            mesh.colored_vertex(fade.left_bottom(), solid);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            ui.painter().add(egui::Shape::mesh(mesh));
        });
}

fn draw_viewer(ctx: &egui::Context, st: &mut OpsState, opacity: f32, dir: &Path) {
    let list = pictures(&st.outbox, dir);
    if list.is_empty() {
        st.viewer.open = false;
        return;
    }
    st.viewer.index = st.viewer.index.min(list.len() - 1);
    let (_, caption, path) = list[st.viewer.index].clone();
    let texture = st.picture(ctx, &path);
    let work = crate::ui::layout::work_area(ctx);
    let pos = pos2(work.center().x - VIEWER_W / 2.0, work.top() + 90.0);
    let mut close = false;
    let mut step: i64 = 0;
    let mut jump = None;
    let count = list.len();
    let index = st.viewer.index;
    let viewer = &mut st.viewer;
    panel(ctx, "viewer", pos, VIEWER_W, opacity, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                hdr(ui, aurora_i18n::tr!("ops-sent"), CYAN);
                text(ui, &caption, 13.0, TEXT);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = close_x(ui);
                });
            });
        });
        rule_below(ui, true);
        let (area, resp) = ui.allocate_exact_size(vec2(VIEWER_W, VIEWER_IMG_H), Sense::click_and_drag());
        ui.painter().rect_filled(area, 0.0, alpha(look::NAVY_PLATE, 0.6));
        match &texture {
            Some(t) => {
                if resp.hovered() {
                    let scroll = ui.input(|i| i.smooth_scroll_delta.y + (i.zoom_delta() - 1.0) * 200.0);
                    if scroll != 0.0 {
                        viewer.zoom = (viewer.zoom * (1.0 + scroll / 400.0)).clamp(1.0, 8.0);
                    }
                }
                if resp.dragged() {
                    viewer.pan += resp.drag_delta();
                }
                if resp.double_clicked() {
                    viewer.zoom = 1.0;
                    viewer.pan = Vec2::ZERO;
                }
                if viewer.zoom <= 1.0 {
                    viewer.pan = Vec2::ZERO;
                }
                let tex = t.size_vec2();
                let fit = (area.width() * 0.96 / tex.x).min(area.height() * 0.96 / tex.y);
                let size = tex * fit * viewer.zoom;
                let r = Rect::from_center_size(area.center() + viewer.pan, size);
                ui.painter().with_clip_rect(area).image(
                    t.id(),
                    r,
                    Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    Color32::WHITE, // theme-guard: content — a picture is drawn untinted
                );
            }
            None => {
                let msg = match st_picture_failed(&path) {
                    true => aurora_i18n::tr!("ops-picture-failed"),
                    false => aurora_i18n::tr!("ops-picture-loading"),
                };
                ui.painter()
                    .text(area.center(), Align2::CENTER_CENTER, msg, FontId::proportional(13.0), DIM);
            }
        }
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 9)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if icon_chip(ui, "chevron-left", aurora_i18n::tr!("ops-previous")).clicked() {
                    step = -1;
                }
                text(ui, &format!("{} / {count}", index + 1), 12.0, DIM);
                if icon_chip(ui, "chevron-right", aurora_i18n::tr!("ops-next")).clicked() {
                    step = 1;
                }
                ui.add_space(12.0);
                text(ui, aurora_i18n::tr!("ops-history"), 12.0, DIM);
                egui::ScrollArea::horizontal().id_salt("auryn-ops-history").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (i, (_, cap, _)) in list.iter().enumerate().rev() {
                            let c = if i == index { CYAN } else { DIM };
                            if link(ui, &board::shorten(cap, 28), c, 12.0).clicked() {
                                jump = Some(i);
                            }
                        }
                    });
                });
            });
        });
    });
    if step != 0 {
        let n = count as i64;
        st.viewer.index = ((index as i64 + step).rem_euclid(n)) as usize;
        st.viewer.zoom = 1.0;
        st.viewer.pan = Vec2::ZERO;
    }
    if let Some(i) = jump {
        st.viewer.index = i;
        st.viewer.zoom = 1.0;
        st.viewer.pan = Vec2::ZERO;
    }
    if close || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        st.viewer.open = false;
    }
}

/// Whether a picture's file is gone (it may still be loading otherwise).
fn st_picture_failed(path: &Path) -> bool {
    !path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_expands() {
        let p = expand_home("~/Developer/auryn/brain");
        assert!(p.ends_with("Developer/auryn/brain"));
        assert!(!p.to_string_lossy().starts_with('~'));
        assert_eq!(expand_home("/abs/x"), PathBuf::from("/abs/x"));
    }

    fn board_with(needs: &[(&str, &str)]) -> Board {
        Board {
            needs_samuel: needs
                .iter()
                .map(|(s, q)| Need {
                    session_id: (*s).into(),
                    question: (*q).into(),
                    title: "T".into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn first_board_makes_no_toast_then_new_needs_do() {
        let mut st = OpsState::default();
        st.toast_needs(&board_with(&[("a", "1"), ("b", "2")]));
        assert!(st.toasts.is_empty());
        st.toast_needs(&board_with(&[("a", "1"), ("b", "2"), ("c", "3")]));
        assert_eq!(st.toasts.len(), 1);
        // The same board again: nothing new.
        st.toast_needs(&board_with(&[("a", "1"), ("b", "2"), ("c", "3")]));
        assert_eq!(st.toasts.len(), 1);
        // Many at once: one toast.
        st.toast_needs(&board_with(&[("d", "4"), ("e", "5"), ("f", "6"), ("g", "7")]));
        assert_eq!(st.toasts.len(), 2);
        assert!(matches!(st.toasts[1].kind, ToastKind::Needs));
    }

    #[test]
    fn new_deliveries_toast() {
        let mut st = OpsState::default();
        let m = |id: &str| Manifest {
            id: id.into(),
            caption: "c".into(),
            ..Default::default()
        };
        st.toast_outbox(&[m("a")]);
        assert!(st.toasts.is_empty());
        st.toast_outbox(&[m("a"), m("b")]);
        assert_eq!(st.toasts.len(), 1);
        assert!(matches!(&st.toasts[0].kind, ToastKind::Sent { manifest } if manifest == "b"));
    }

    #[test]
    fn pictures_flatten_in_order() {
        let m = Manifest {
            id: "m".into(),
            caption: "cap".into(),
            files: vec![
                outbox::OutFile {
                    path: "a.png".into(),
                    kind: "image".into(),
                },
                outbox::OutFile {
                    path: "b.ogg".into(),
                    kind: "audio".into(),
                },
            ],
            created_at: String::new(),
        };
        let list = pictures(&[m], Path::new("/o"));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].2, PathBuf::from("/o/a.png"));
    }
}
