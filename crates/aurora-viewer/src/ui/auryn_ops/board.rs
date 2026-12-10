//! The board Auryn keeps (auryn/brain/board.json): the projects and their
//! sessions by bucket, what needs Samuel, and the focus. Every field is
//! optional: Auryn adds fields over time, and an older or a newer file must
//! still read.

use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default)]
pub struct Board {
    pub generated_at: String,
    pub projects: Vec<Project>,
    pub needs_samuel: Vec<Need>,
    pub focus: Option<Focus>,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default)]
pub struct Project {
    pub name: String,
    pub items: Vec<Item>,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default)]
pub struct Item {
    pub session_id: String,
    pub title: String,
    pub purpose: String,
    pub state: String,
    /// needs, running, waiting, parked, shipped or hidden.
    pub bucket: String,
    pub waiting_on: Option<String>,
    pub next_step: Option<String>,
    pub last_activity: String,
}

#[derive(Deserialize, Default, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Need {
    pub session_id: String,
    pub title: String,
    pub question: String,
    pub why_it_matters: String,
    /// A short reason line ("blocks the chicken release · asked 24 Oct").
    pub why: Option<String>,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default)]
pub struct Focus {
    pub project: String,
    pub where_you_left_off: String,
    pub session_id: String,
    pub steps: Vec<Step>,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default)]
pub struct Step {
    pub label: String,
    pub done: bool,
}

/// What a frame of the board needs from the file, computed once per read.
impl Board {
    pub fn parse(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// The items of one bucket, across the projects.
    pub fn bucket(&self, bucket: &str) -> Vec<&Item> {
        self.projects
            .iter()
            .flat_map(|p| p.items.iter())
            .filter(|i| i.bucket == bucket)
            .collect()
    }

    /// The ticker's line: what is running, and its next step.
    pub fn ticker(&self) -> String {
        self.bucket("running")
            .iter()
            .map(|i| match i.next_step.as_deref().filter(|s| !s.is_empty()) {
                Some(next) => format!("{}: {next}", i.title),
                None => i.title.clone(),
            })
            .collect::<Vec<_>>()
            .join("  ·  ")
    }
}

impl Need {
    /// What tells one need from another across reads: the same session can
    /// ask a new question.
    pub fn key(&self) -> String {
        format!("{}\u{1f}{}", self.session_id, self.question)
    }

    /// The reason line: `why`, else the first sentence of `why_it_matters`.
    pub fn reason(&self) -> Option<String> {
        let long = self.why_it_matters.trim();
        if let Some(why) = self.why.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
            // A `why` cut from why_it_matters by the board's writer gives
            // way to the whole sentence it was cut from.
            if !(long.len() > why.len() && long.starts_with(why)) {
                return Some(why.to_owned());
            }
        }
        if long.is_empty() {
            return None;
        }
        // The first sentence, whole; a longer one ends in "…", never cut
        // silently.
        let first = match long.find(". ") {
            Some(i) => &long[..i],
            None => long.trim_end_matches('.'),
        };
        Some(shorten(first.trim(), 180))
    }
}

impl Focus {
    /// The current step: (its index from 0, the number of steps, its label),
    /// the first one not done; `None` with no steps or all done.
    pub fn current(&self) -> Option<(usize, usize, &str)> {
        let i = self.steps.iter().position(|s| !s.done)?;
        Some((i, self.steps.len(), self.steps[i].label.as_str()))
    }
}

/// The needs that were not there before, in the board's order.
pub fn new_needs<'a>(seen: &HashSet<String>, board: &'a Board) -> Vec<&'a Need> {
    board.needs_samuel.iter().filter(|n| !seen.contains(&n.key())).collect()
}

/// The badge's number: up to 9, then "9+".
pub fn badge_count(n: usize) -> String {
    if n > 9 { "9+".to_owned() } else { n.to_string() }
}

/// `s` cut to `max` characters with an ellipsis, on a char boundary.
pub fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "generated_at": "2026-12-09T23:51:45Z",
      "projects": [
        {"name": "Aurora", "items": [
          {"session_id": "a", "title": "Merge", "bucket": "running", "next_step": "Build it"},
          {"session_id": "b", "title": "Animesh", "bucket": "waiting"},
          {"session_id": "c", "title": "Board", "bucket": "shipped", "unknown_field": 3}
        ]},
        {"name": "Web", "items": [{"session_id": "d", "title": "CRM", "bucket": "running"}]}
      ],
      "needs_samuel": [
        {"session_id": "x", "title": "Web", "question": "Run update?", "why_it_matters": "Open endpoint. Asked 24 Oct."},
        {"session_id": "y", "title": "Hub", "question": "Rewards?", "why": "decides release day"}
      ],
      "focus": {"project": "OPS", "where_you_left_off": "mockup sent",
                "steps": [{"label": "Web", "done": true}, {"label": "Overlay", "done": false}]}
    }"#;

    #[test]
    fn reads_a_full_board() {
        let b = Board::parse(SAMPLE).expect("sample parses");
        assert_eq!(b.bucket("running").len(), 2);
        assert_eq!(b.bucket("shipped").len(), 1);
        assert_eq!(b.needs_samuel.len(), 2);
        assert_eq!(b.ticker(), "Merge: Build it  ·  CRM");
        let f = b.focus.expect("focus");
        assert_eq!(f.current(), Some((1, 2, "Overlay")));
    }

    #[test]
    fn missing_fields_read_as_empty() {
        let b = Board::parse("{}").expect("empty object parses");
        assert!(b.needs_samuel.is_empty());
        assert!(b.focus.is_none());
        let b = Board::parse(r#"{"focus": {"project": "P"}, "needs_samuel": [{"question": "Q"}]}"#).expect("parses");
        assert_eq!(b.focus.expect("focus").current(), None);
        assert_eq!(b.needs_samuel[0].reason(), None);
        assert!(Board::parse("not json").is_err());
    }

    #[test]
    fn reason_prefers_why() {
        let b = Board::parse(SAMPLE).expect("sample parses");
        assert_eq!(b.needs_samuel[0].reason().as_deref(), Some("Open endpoint"));
        let n = Need {
            why_it_matters: "Its page cannot be (yet) shown. Asked.".into(),
            ..Default::default()
        };
        assert_eq!(n.reason().as_deref(), Some("Its page cannot be (yet) shown"));
        let n = Need {
            why_it_matters: "x".repeat(300),
            ..Default::default()
        };
        assert!(n.reason().is_some_and(|r| r.ends_with('…') && r.chars().count() == 180));
        assert_eq!(b.needs_samuel[1].reason().as_deref(), Some("decides release day"));
        let n = Need {
            why: Some("Its page cannot be".into()),
            why_it_matters: "Its page cannot be written without this. Later.".into(),
            ..Default::default()
        };
        assert_eq!(n.reason().as_deref(), Some("Its page cannot be written without this"));
    }

    #[test]
    fn new_needs_are_the_unseen_ones() {
        let b = Board::parse(SAMPLE).expect("sample parses");
        let mut seen: HashSet<String> = HashSet::new();
        assert_eq!(new_needs(&seen, &b).len(), 2);
        seen.insert(b.needs_samuel[0].key());
        let fresh = new_needs(&seen, &b);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].session_id, "y");
    }

    #[test]
    fn badge_and_shorten() {
        assert_eq!(badge_count(0), "0");
        assert_eq!(badge_count(9), "9");
        assert_eq!(badge_count(24), "9+");
        assert_eq!(shorten("abc", 5), "abc");
        assert_eq!(shorten("abcdefgh", 5), "abcd…");
        assert_eq!(shorten("ééééééé", 4), "ééé…");
    }
}
