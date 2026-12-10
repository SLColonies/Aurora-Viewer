//! The overlay's two signals: the chime of a toast, and the eyepiece's
//! voice pings on channel 717 (LSL `AURYN_Ops_Eyepiece` v0.3.0 listens for
//! `eyepiece:talk 1` and `eyepiece:talk 0`).

use std::time::{Duration, Instant};

pub const SAMPLE_RATE: u32 = 48_000;

/// The chime: two soft sines, 880 Hz then 1318 Hz 0.13 s later, each with a
/// 20 ms rise to 0.12 and an exponential fall to 0.001 at 0.6 s (the
/// mockup's Web Audio envelope). Mono samples at [`SAMPLE_RATE`].
pub fn chime() -> Vec<f32> {
    const NOTES: [(f32, f32); 2] = [(880.0, 0.0), (1318.0, 0.13)];
    const PEAK: f32 = 0.12;
    const ATTACK: f32 = 0.02;
    const FALL: f32 = 0.6;
    const LENGTH: f32 = 0.13 + 0.7;
    let rate = SAMPLE_RATE as f32;
    let n = (LENGTH * rate) as usize;
    let mut out = vec![0.0_f32; n];
    // ln(0.001 / PEAK) over the fall: the exponential ramp's rate.
    let k = (0.001_f32 / PEAK).ln() / (FALL - ATTACK);
    for (freq, start) in NOTES {
        for (i, s) in out.iter_mut().enumerate() {
            let t = i as f32 / rate - start;
            if !(0.0..0.7).contains(&t) {
                continue;
            }
            let env = if t < ATTACK {
                PEAK * t / ATTACK
            } else if t < FALL {
                PEAK * (k * (t - ATTACK)).exp()
            } else {
                0.0
            };
            *s += env * (std::f32::consts::TAU * freq * t).sin();
        }
    }
    out
}

/// The channel the eyepiece listens on.
pub const EYEPIECE_CHANNEL: i32 = 717;
/// How often "talking" is said again while the voice goes on.
pub const EYEPIECE_REPEAT: Duration = Duration::from_secs(5);
/// How long the voice stays "talking" after the level drops: words have
/// gaps, and the eyepiece must not flicker between them.
pub const EYEPIECE_HANG: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct Eyepiece {
    /// Whether the eyepiece was last told we talk.
    told_talking: bool,
    last_sent: Option<Instant>,
    last_voice: Option<Instant>,
}

impl Eyepiece {
    /// Given whether our voice is heard this frame, the line to say on
    /// [`EYEPIECE_CHANNEL`], if any.
    pub fn tick(&mut self, speaking: bool, now: Instant) -> Option<&'static str> {
        if speaking {
            self.last_voice = Some(now);
        }
        let talking = self.last_voice.is_some_and(|t| now.duration_since(t) < EYEPIECE_HANG);
        if talking {
            let due = !self.told_talking || self.last_sent.is_none_or(|t| now.duration_since(t) >= EYEPIECE_REPEAT);
            if due {
                self.told_talking = true;
                self.last_sent = Some(now);
                return Some("eyepiece:talk 1");
            }
        } else if self.told_talking {
            self.told_talking = false;
            self.last_sent = Some(now);
            return Some("eyepiece:talk 0");
        }
        None
    }

    /// The line to say when the feature is switched off mid-sentence.
    pub fn stop(&mut self) -> Option<&'static str> {
        self.last_voice = None;
        std::mem::take(&mut self.told_talking).then_some("eyepiece:talk 0")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chime_is_soft_and_short() {
        let c = chime();
        assert_eq!(c.len(), (0.83 * SAMPLE_RATE as f32) as usize);
        let peak = c.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.1 && peak < 0.25, "peak {peak}");
        assert!(c.last().is_some_and(|s| s.abs() < 0.001));
    }

    #[test]
    fn eyepiece_says_talk_every_five_seconds_then_stops() {
        let t0 = Instant::now();
        let mut e = Eyepiece::default();
        assert_eq!(e.tick(false, t0), None);
        assert_eq!(e.tick(true, t0), Some("eyepiece:talk 1"));
        assert_eq!(e.tick(true, t0 + Duration::from_secs(2)), None);
        // A gap between words does not end it.
        assert_eq!(e.tick(false, t0 + Duration::from_millis(2500)), None);
        assert_eq!(e.tick(true, t0 + Duration::from_secs(5)), Some("eyepiece:talk 1"));
        assert_eq!(e.tick(false, t0 + Duration::from_secs(6)), None);
        assert_eq!(e.tick(false, t0 + Duration::from_millis(6600)), Some("eyepiece:talk 0"));
        assert_eq!(e.tick(false, t0 + Duration::from_secs(20)), None);
    }

    #[test]
    fn eyepiece_stop_only_when_talking() {
        let t0 = Instant::now();
        let mut e = Eyepiece::default();
        assert_eq!(e.stop(), None);
        e.tick(true, t0);
        assert_eq!(e.stop(), Some("eyepiece:talk 0"));
        assert_eq!(e.stop(), None);
    }
}
