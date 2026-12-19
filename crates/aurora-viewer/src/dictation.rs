//! Agent Chat dictation: speak a message instead of typing it.
//!
//! The person at the viewer holds a key (or clicks the microphone button of
//! the Agent Chat box); the default input device is recorded on a capture
//! of its own, and the clip is transcribed on this computer by a local
//! Whisper (`dictation/whisper_helper.py`, run with the Python that
//! openai-whisper is installed in). The text lands in the chat's input to
//! be checked and sent, or is sent at once with `dictation.auto_send`.
//!
//! - Nothing leaves the computer: the audio stays in memory and goes to the
//!   helper through a pipe; the helper loads its model once and keeps it.
//! - Voice is never sent while recording: the app's `talking()` is false
//!   for as long as [`Dictation::recording`] is.
//! - The capture cancels the viewer's own sound with an echo reference of
//!   its own ([`aurora_audio::EchoReference::listener`]), so what the
//!   speakers play is not transcribed and voice's echo canceller loses
//!   nothing.
//!
//! macOS system dictation does not reach the viewer's own text fields,
//! which is why this exists.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use aurora_audio::{CAPTURE_SAMPLE_RATE, EchoReference, MicCapture, MicProcessing};
use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};

/// The helper, embedded so a packaged viewer needs no file beside it.
const HELPER: &str = include_str!("dictation/whisper_helper.py");
/// Whisper's sample rate.
const WHISPER_RATE: u32 = 16_000;
/// Shorter than this is a slip of the key, not speech.
const MIN_CLIP: Duration = Duration::from_millis(400);
/// A recording stops by itself after this long.
pub const MAX_CLIP: Duration = Duration::from_secs(120);
/// No 30 ms frame louder than this (RMS, after the capture's processing):
/// nothing was said. Whisper invents a "Thank you." for silence otherwise.
const SPEECH_RMS: f32 = 0.004;

/// Where the helper's Python is looked for when `dictation.python` is
/// empty: the launcher of the `whisper` command names it.
const WHISPER_LAUNCHERS: &[&str] = &["/opt/homebrew/bin/whisper", "/usr/local/bin/whisper"];

/// What the transcriber runs with (the `dictation` settings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineConfig {
    /// The Python interpreter; empty: found from the `whisper` command.
    pub python: String,
    pub model: String,
    /// The spoken language ("en"); empty: Whisper guesses.
    pub language: String,
    /// Words Whisper should expect (names it would misspell).
    pub prompt: String,
}

/// Where the recording comes from.
pub struct MicSource {
    /// The input device (`None`: the system default).
    pub device: Option<String>,
    pub processing: MicProcessing,
    /// The viewer's sound, to cancel it (the audio engine's reference).
    pub reference: Option<EchoReference>,
    pub gain: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Recording,
    Transcribing,
}

/// What the Agent Chat box shows of dictation, set by the app each frame.
#[derive(Debug, Clone, Default)]
pub struct DictationView {
    /// Dictation is on (`dictation.enabled`): the button shows.
    pub enabled: bool,
    pub phase: Phase,
    /// Seconds recorded.
    pub secs: f32,
    /// Microphone level, 0..1.
    pub level: f32,
    pub error: Option<String>,
    /// The hotkey's name for the button's tip; empty: none.
    pub hotkey: String,
}

/// What a key press or release does ([`Dictation::hotkey`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    Start,
    /// Stop and transcribe.
    Stop,
    /// Stop and throw the recording away.
    Cancel,
    None,
}

struct Recording {
    mic: MicCapture,
    samples: Vec<f32>,
    started: Instant,
}

enum Job {
    Warm(EngineConfig),
    Clip(EngineConfig, Vec<f32>),
}

/// The helper process, on a thread of its own (model loading and
/// transcription never hold a frame).
struct Engine {
    jobs: Sender<Job>,
    results: Receiver<Result<String, String>>,
}

impl Engine {
    fn spawn() -> Option<Self> {
        let (jobs, job_rx) = unbounded::<Job>();
        let (result_tx, results) = unbounded();
        std::thread::Builder::new()
            .name("aurora-dictation".into())
            .spawn(move || engine_main(&job_rx, &result_tx))
            .map_err(|e| log::warn!("dictation: no thread: {e}"))
            .ok()?;
        Some(Self { jobs, results })
    }
}

struct Helper {
    config: EngineConfig,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn engine_main(jobs: &Receiver<Job>, results: &Sender<Result<String, String>>) {
    let mut helper: Option<Helper> = None;
    while let Ok(job) = jobs.recv() {
        let (config, clip) = match job {
            Job::Warm(c) => (c, None),
            Job::Clip(c, s) => (c, Some(s)),
        };
        if helper.as_ref().is_some_and(|h| h.config != config) {
            helper = None;
        }
        if helper.is_none() {
            match start_helper(&config) {
                Ok(h) => helper = Some(h),
                Err(e) => {
                    log::warn!("dictation: {e}");
                    if clip.is_some() {
                        let _ = results.send(Err(e));
                    }
                    continue;
                }
            }
        }
        let Some(samples) = clip else { continue };
        let Some(h) = helper.as_mut() else { continue };
        let result = transcribe(h, &samples);
        if result.is_err() {
            // a helper that failed once starts afresh next time
            helper = None;
        }
        let _ = results.send(result);
    }
}

/// The Python to run the helper with: the setting, else the interpreter of
/// the installed `whisper` command, else `python3`.
pub fn resolve_python(setting: &str) -> String {
    let setting = setting.trim();
    if !setting.is_empty() {
        return expand_home(setting);
    }
    let path_dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join("whisper")).collect::<Vec<_>>())
        .unwrap_or_default();
    let launchers = WHISPER_LAUNCHERS.iter().map(std::path::PathBuf::from).chain(path_dirs);
    for launcher in launchers {
        if let Some(python) = std::fs::read_to_string(&launcher).ok().as_deref().and_then(shebang_interpreter)
            && std::path::Path::new(&python).exists()
        {
            return python;
        }
    }
    "python3".to_owned()
}

/// The interpreter a script's `#!` line names (`#!/usr/bin/env python3`
/// gives `python3`).
fn shebang_interpreter(script: &str) -> Option<String> {
    let line = script.lines().next()?.strip_prefix("#!")?.trim();
    let mut words = line.split_whitespace();
    let first = words.next()?;
    if first.ends_with("/env") {
        return words.find(|w| !w.starts_with('-')).map(str::to_owned);
    }
    Some(first.to_owned())
}

fn expand_home(path: &str) -> String {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => std::path::Path::new(&home).join(rest).to_string_lossy().into_owned(),
        _ => path.to_owned(),
    }
}

fn start_helper(config: &EngineConfig) -> Result<Helper, String> {
    let python = resolve_python(&config.python);
    let model = if config.model.trim().is_empty() {
        "small.en"
    } else {
        config.model.trim()
    };
    log::info!("dictation: starting Whisper ({model}) with {python}");
    let mut child = Command::new(&python)
        .arg("-I")
        .arg("-c")
        .arg(HELPER)
        .arg(model)
        .arg(config.language.trim())
        .arg(config.prompt.trim())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| aurora_i18n::tr!("dictation-no-python", python = python.clone(), error = e.to_string()).to_owned())?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        return Err(aurora_i18n::tr!("dictation-failed", error = "no pipe").to_owned());
    };
    let mut helper = Helper {
        config: config.clone(),
        child,
        stdin,
        stdout: BufReader::new(stdout),
    };
    let started = Instant::now();
    match read_reply(&mut helper.stdout)? {
        Reply::Ready => {
            log::info!("dictation: Whisper ready in {:.1} s", started.elapsed().as_secs_f32());
            Ok(helper)
        }
        Reply::Error(e) => Err(aurora_i18n::tr!("dictation-no-whisper", error = e).to_owned()),
        Reply::Text(_) => Err(aurora_i18n::tr!("dictation-failed", error = "unexpected reply").to_owned()),
    }
}

enum Reply {
    Ready,
    Text(String),
    Error(String),
}

fn read_reply(stdout: &mut BufReader<ChildStdout>) -> Result<Reply, String> {
    // blocking is fine on this thread: a helper that dies ends the read
    let mut line = String::new();
    let n = stdout
        .read_line(&mut line)
        .map_err(|e| aurora_i18n::tr!("dictation-failed", error = e.to_string()).to_owned())?;
    if n == 0 {
        return Err(aurora_i18n::tr!("dictation-failed", error = "the transcriber stopped").to_owned());
    }
    parse_reply(&line)
}

fn parse_reply(line: &str) -> Result<Reply, String> {
    let v: serde_json::Value =
        serde_json::from_str(line.trim()).map_err(|e| aurora_i18n::tr!("dictation-failed", error = e.to_string()).to_owned())?;
    if v.get("ready").and_then(serde_json::Value::as_bool) == Some(true) {
        Ok(Reply::Ready)
    } else if let Some(text) = v.get("text").and_then(serde_json::Value::as_str) {
        Ok(Reply::Text(text.to_owned()))
    } else {
        Ok(Reply::Error(
            v.get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown reply")
                .to_owned(),
        ))
    }
}

fn transcribe(h: &mut Helper, samples: &[f32]) -> Result<String, String> {
    let fail = |e: std::io::Error| aurora_i18n::tr!("dictation-failed", error = e.to_string()).to_owned();
    let mut bytes = Vec::with_capacity(samples.len() * 4 + 16);
    bytes.extend_from_slice(format!("{}\n", samples.len()).as_bytes());
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    h.stdin.write_all(&bytes).map_err(fail)?;
    h.stdin.flush().map_err(fail)?;
    match read_reply(&mut h.stdout)? {
        Reply::Text(t) => Ok(t),
        Reply::Error(e) => Err(aurora_i18n::tr!("dictation-failed", error = e).to_owned()),
        Reply::Ready => Err(aurora_i18n::tr!("dictation-failed", error = "unexpected reply").to_owned()),
    }
}

/// 48 kHz to Whisper's 16 kHz: each three samples averaged (a box filter
/// against the worst aliasing; speech has little above 8 kHz).
pub fn to_whisper_rate(samples: &[f32]) -> Vec<f32> {
    const STEP: usize = (CAPTURE_SAMPLE_RATE / WHISPER_RATE) as usize;
    samples
        .as_chunks::<STEP>()
        .0
        .iter()
        .map(|c| c.iter().sum::<f32>() / STEP as f32)
        .collect()
}

/// Whether anything louder than silence is in the clip (30 ms frames).
pub fn has_speech(samples: &[f32], rate: u32) -> bool {
    let frame = (rate as usize * 30 / 1000).max(1);
    samples
        .chunks(frame)
        .any(|c| (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt() > SPEECH_RMS)
}

/// Whether a key code name is a modifier (it also goes on to the shortcuts).
pub fn is_modifier(key: &str) -> bool {
    matches!(
        key,
        "AltLeft" | "AltRight" | "ControlLeft" | "ControlRight" | "ShiftLeft" | "ShiftRight" | "SuperLeft" | "SuperRight" | "Fn"
    )
}

/// The hotkey as the button's tip says it ("Right ⌥ Option").
pub fn hotkey_label(key: &str) -> String {
    let mac = cfg!(target_os = "macos");
    let side = |k: &str| {
        if k.ends_with("Right") {
            "Right "
        } else if k.ends_with("Left") {
            "Left "
        } else {
            ""
        }
    };
    match key {
        "" => String::new(),
        "AltLeft" | "AltRight" => format!("{}{}", side(key), if mac { "⌥ Option" } else { "Alt" }),
        "ControlLeft" | "ControlRight" => format!("{}Ctrl", side(key)),
        "ShiftLeft" | "ShiftRight" => format!("{}Shift", side(key)),
        "SuperLeft" | "SuperRight" => format!("{}{}", side(key), if mac { "⌘ Command" } else { "Win" }),
        k => k.strip_prefix("Key").or_else(|| k.strip_prefix("Digit")).unwrap_or(k).to_owned(),
    }
}

/// Agent Chat's dictation: the recording, the transcriber and the hotkey.
#[derive(Default)]
pub struct Dictation {
    recording: Option<Recording>,
    engine: Option<Engine>,
    /// A clip is with the transcriber.
    pending: bool,
    error: Option<String>,
    /// The hotkey is held (hold mode), and whether another key or a click
    /// came while it was: then it was a modifier, not dictation.
    hotkey_down: bool,
    hotkey_spoiled: bool,
}

impl Dictation {
    pub fn recording(&self) -> bool {
        self.recording.is_some()
    }

    pub fn phase(&self) -> Phase {
        if self.recording.is_some() {
            Phase::Recording
        } else if self.pending {
            Phase::Transcribing
        } else {
            Phase::Idle
        }
    }

    pub fn view(&self, enabled: bool, hotkey: &str) -> DictationView {
        DictationView {
            enabled,
            phase: self.phase(),
            secs: self.recording.as_ref().map_or(0.0, |r| r.started.elapsed().as_secs_f32()),
            level: self
                .recording
                .as_ref()
                .map_or(0.0, |r| (r.mic.level() / aurora_audio::OVERDRIVEN_POWER_LEVEL).clamp(0.0, 1.0)),
            error: self.error.clone(),
            hotkey: hotkey.to_owned(),
        }
    }

    /// Starts recording (and the transcriber, so its model loads while the
    /// person speaks). False when there is no microphone.
    pub fn start(&mut self, source: MicSource, config: &EngineConfig) -> bool {
        if self.recording.is_some() {
            return true;
        }
        self.error = None;
        let mic = match MicCapture::open(source.device) {
            Ok(m) => m,
            Err(e) => {
                log::warn!("dictation: microphone unavailable: {e}");
                self.error = Some(aurora_i18n::tr!("dictation-no-microphone", error = e.to_string()).to_owned());
                return false;
            }
        };
        let processing = MicProcessing {
            echo_cancellation: true,
            ..source.processing
        };
        mic.set_processing(processing, source.reference.as_ref().map(EchoReference::listener));
        mic.set_gain(source.gain);
        if self.engine.is_none() {
            self.engine = Engine::spawn();
        }
        if let Some(engine) = &self.engine {
            let _ = engine.jobs.send(Job::Warm(config.clone()));
        }
        self.recording = Some(Recording {
            mic,
            samples: Vec::with_capacity(CAPTURE_SAMPLE_RATE as usize * 10),
            started: Instant::now(),
        });
        true
    }

    /// Stops recording and hands the clip to the transcriber; a slip or a
    /// silent clip is dropped.
    pub fn stop(&mut self, config: &EngineConfig) {
        let Some(mut rec) = self.recording.take() else { return };
        drain(&mut rec);
        let long_enough = rec.started.elapsed() >= MIN_CLIP;
        drop(rec.mic);
        if !long_enough {
            return;
        }
        if !has_speech(&rec.samples, CAPTURE_SAMPLE_RATE) {
            self.error = Some(aurora_i18n::tr!("dictation-nothing-heard").to_owned());
            return;
        }
        let clip = to_whisper_rate(&rec.samples);
        if self.engine.is_none() {
            self.engine = Engine::spawn();
        }
        if let Some(engine) = &self.engine
            && engine.jobs.send(Job::Clip(config.clone(), clip)).is_ok()
        {
            self.pending = true;
        }
    }

    /// Stops recording and throws it away.
    pub fn cancel(&mut self) {
        self.recording = None;
    }

    /// Each frame: keeps the recording drained (the capture buffers one
    /// second) and stops it at [`MAX_CLIP`]. Returns a finished
    /// transcription (trimmed, never empty).
    pub fn poll(&mut self, config: &EngineConfig) -> Option<String> {
        if let Some(rec) = &mut self.recording {
            drain(rec);
            if rec.started.elapsed() >= MAX_CLIP {
                self.stop(config);
            }
        }
        let engine = self.engine.as_ref()?;
        match engine.results.try_recv() {
            Ok(Ok(text)) => {
                self.pending = false;
                let text = text.trim().to_owned();
                if text.is_empty() {
                    self.error = Some(aurora_i18n::tr!("dictation-nothing-heard").to_owned());
                    None
                } else {
                    self.error = None;
                    Some(text)
                }
            }
            Ok(Err(e)) => {
                self.pending = false;
                self.error = Some(e);
                None
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.pending = false;
                self.engine = None;
                None
            }
        }
    }

    /// The hotkey, from the window's raw key events: `key` is the key's
    /// code name (winit `KeyCode`, "AltRight"), `hotkey` the setting.
    /// Hold mode records while it is held; a key pressed meanwhile means it
    /// was used as a modifier, and the recording is thrown away. Toggle
    /// mode starts and stops on presses.
    pub fn hotkey(&mut self, key: &str, pressed: bool, repeat: bool, hotkey: &str, hold: bool) -> HotkeyAction {
        if hotkey.is_empty() || key != hotkey {
            if pressed && self.hotkey_down {
                self.hotkey_spoiled = true;
            }
            return HotkeyAction::None;
        }
        if repeat {
            return HotkeyAction::None;
        }
        if !hold {
            return match (pressed, self.recording.is_some()) {
                (true, false) => HotkeyAction::Start,
                (true, true) => HotkeyAction::Stop,
                _ => HotkeyAction::None,
            };
        }
        if pressed {
            self.hotkey_down = true;
            self.hotkey_spoiled = false;
            if self.recording.is_some() {
                HotkeyAction::None
            } else {
                HotkeyAction::Start
            }
        } else {
            let spoiled = std::mem::take(&mut self.hotkey_spoiled);
            if !std::mem::take(&mut self.hotkey_down) || self.recording.is_none() {
                HotkeyAction::None
            } else if spoiled {
                HotkeyAction::Cancel
            } else {
                HotkeyAction::Stop
            }
        }
    }

    /// A mouse press while the hotkey is held: it was a modifier
    /// (Option-click), not dictation.
    pub fn pointer_pressed(&mut self) {
        if self.hotkey_down {
            self.hotkey_spoiled = true;
        }
    }

    /// The window lost the keyboard: a held hotkey's release will not come.
    pub fn focus_lost(&mut self) {
        if std::mem::take(&mut self.hotkey_down) {
            self.hotkey_spoiled = false;
            self.cancel();
        }
    }
}

fn drain(rec: &mut Recording) {
    let mut buf = [0.0f32; 4800];
    loop {
        let n = rec.mic.read(&mut buf);
        if n == 0 {
            break;
        }
        let room = (MAX_CLIP.as_secs() as usize * CAPTURE_SAMPLE_RATE as usize).saturating_sub(rec.samples.len());
        rec.samples.extend_from_slice(&buf[..n.min(room)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_records_while_held_and_a_second_key_makes_it_a_modifier() {
        let mut d = Dictation::default();
        assert_eq!(d.hotkey("AltRight", true, false, "AltRight", true), HotkeyAction::Start);
        // the app starts it; a recording is needed for a release to stop
        d.recording = Some(Recording {
            mic: MicCapture::virtual_input().1,
            samples: Vec::new(),
            started: Instant::now(),
        });
        assert_eq!(
            d.hotkey("AltRight", true, true, "AltRight", true),
            HotkeyAction::None,
            "auto-repeat"
        );
        assert_eq!(d.hotkey("AltRight", false, false, "AltRight", true), HotkeyAction::Stop);

        assert_eq!(
            d.hotkey("AltRight", true, false, "AltRight", true),
            HotkeyAction::None,
            "already recording"
        );
        assert_eq!(d.hotkey("ArrowLeft", true, false, "AltRight", true), HotkeyAction::None);
        assert_eq!(d.hotkey("AltRight", false, false, "AltRight", true), HotkeyAction::Cancel);

        d.hotkey("AltRight", true, false, "AltRight", true);
        d.pointer_pressed();
        assert_eq!(
            d.hotkey("AltRight", false, false, "AltRight", true),
            HotkeyAction::Cancel,
            "Option-click"
        );
    }

    #[test]
    fn toggle_mode_starts_and_stops_on_presses_and_no_hotkey_does_nothing() {
        let mut d = Dictation::default();
        assert_eq!(d.hotkey("F13", true, false, "F13", false), HotkeyAction::Start);
        d.recording = Some(Recording {
            mic: MicCapture::virtual_input().1,
            samples: Vec::new(),
            started: Instant::now(),
        });
        assert_eq!(d.hotkey("F13", false, false, "F13", false), HotkeyAction::None);
        assert_eq!(d.hotkey("F13", true, false, "F13", false), HotkeyAction::Stop);
        assert_eq!(d.hotkey("AltRight", true, false, "", true), HotkeyAction::None);
    }

    #[test]
    fn losing_focus_while_held_throws_the_recording_away() {
        let mut d = Dictation::default();
        d.hotkey("AltRight", true, false, "AltRight", true);
        d.recording = Some(Recording {
            mic: MicCapture::virtual_input().1,
            samples: Vec::new(),
            started: Instant::now(),
        });
        d.focus_lost();
        assert!(!d.recording());
        assert_eq!(d.hotkey("AltRight", false, false, "AltRight", true), HotkeyAction::None);
    }

    #[test]
    fn the_clip_goes_to_sixteen_kilohertz_and_silence_is_not_speech() {
        let tone: Vec<f32> = (0..48_000)
            .map(|i| 0.2 * (i as f32 * 2.0 * std::f32::consts::PI * 220.0 / 48_000.0).sin())
            .collect();
        let clip = to_whisper_rate(&tone);
        assert_eq!(clip.len(), 16_000);
        let rms = (clip.iter().map(|s| s * s).sum::<f32>() / clip.len() as f32).sqrt();
        assert!((rms - 0.2 / 2f32.sqrt()).abs() < 0.01, "a 220 Hz tone keeps its level: {rms}");
        assert!(has_speech(&tone, 48_000));
        assert!(!has_speech(&vec![0.001; 48_000], 48_000));
        assert!(!has_speech(&[], 48_000));
    }

    #[test]
    fn the_python_comes_from_the_setting_or_the_whisper_launcher() {
        assert_eq!(resolve_python("/opt/py/bin/python3"), "/opt/py/bin/python3");
        assert_eq!(
            shebang_interpreter("#!/opt/homebrew/Cellar/openai-whisper/1/libexec/bin/python\nimport x").as_deref(),
            Some("/opt/homebrew/Cellar/openai-whisper/1/libexec/bin/python")
        );
        assert_eq!(shebang_interpreter("#!/usr/bin/env -S python3 -u\n").as_deref(), Some("python3"));
        assert_eq!(shebang_interpreter("no shebang"), None);
    }

    #[test]
    fn the_hotkey_is_named_and_modifiers_pass_on() {
        assert!(hotkey_label("AltRight").starts_with("Right "));
        assert_eq!(hotkey_label("KeyD"), "D");
        assert_eq!(hotkey_label("F13"), "F13");
        assert_eq!(hotkey_label(""), "");
        assert!(is_modifier("AltRight") && !is_modifier("F13"));
    }

    #[test]
    fn helper_replies_are_read() {
        assert!(matches!(parse_reply("{\"ready\": true}\n"), Ok(Reply::Ready)));
        assert!(matches!(parse_reply("{\"text\": \"go north\"}"), Ok(Reply::Text(t)) if t == "go north"));
        assert!(matches!(parse_reply("{\"error\": \"no model\"}"), Ok(Reply::Error(e)) if e == "no model"));
        assert!(parse_reply("not json").is_err());
    }

    /// The real helper, with the Whisper on this computer: a spoken clip
    /// (made with macOS `say`) comes back as its words. Run with
    /// `AURORA_DICTATION_E2E=1 cargo test -p aurora-viewer dictation_e2e -- --nocapture`.
    #[test]
    fn dictation_e2e_with_local_whisper() {
        if std::env::var_os("AURORA_DICTATION_E2E").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("aurora-dictation-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let aiff = dir.join("clip.aiff");
        let raw = dir.join("clip.f32");
        let ok = Command::new("say")
            .arg("-o")
            .arg(&aiff)
            .arg("Please check the hen house before dinner.")
            .status()
            .unwrap();
        assert!(ok.success());
        let ok = Command::new("afconvert")
            .args(["-f", "caff", "-d", "LEF32@48000", "-c", "1"])
            .arg(&aiff)
            .arg(&raw)
            .status()
            .unwrap();
        assert!(ok.success());
        let bytes = std::fs::read(&raw).unwrap();
        // CAF: the samples are the last chunk ("data", 8-byte size, 4-byte edit count)
        let at = bytes.windows(4).rposition(|w| w == b"data").unwrap() + 16;
        let samples: Vec<f32> = bytes[at..].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect();
        std::fs::remove_dir_all(&dir).ok();
        assert!(has_speech(&samples, 48_000));
        let config = EngineConfig {
            python: String::new(),
            model: std::env::var("AURORA_DICTATION_MODEL").unwrap_or_else(|_| "base.en".into()),
            language: "en".into(),
            prompt: String::new(),
        };
        let mut helper = start_helper(&config).expect("the helper starts");
        let started = Instant::now();
        let text = transcribe(&mut helper, &to_whisper_rate(&samples)).expect("a transcription");
        println!("dictation e2e: {text:?} in {:.2} s", started.elapsed().as_secs_f32());
        let lower = text.to_lowercase();
        assert!(lower.contains("hen house") || lower.contains("henhouse"), "{text}");
        assert!(lower.contains("dinner"), "{text}");
    }
}
