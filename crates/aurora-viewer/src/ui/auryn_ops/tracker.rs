//! The tracker Auryn keeps for Samuel (auryn/brain/tracker/tracker.json):
//! projects, their tasks and one level of sub-tasks, what needs him, the
//! history, pictures and sessions of each project. The contract is
//! auryn/brain/tracker/SCHEMA.md (v1).
//!
//! The overlay only reads tracker.json: its one writer is Auryn's
//! tracker_apply.py. Each thing Samuel does in the HUD is one action file
//! written into tracker/inbox/ (a temporary name, then a rename, so the
//! script never reads half a file). A tick shows at once and stays shown
//! until tracker.json says the same (`Pending`).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// How long an action not yet seen in tracker.json is still shown as done
/// (the script runs on every inbox change; a minute means it is not running).
pub const PENDING_SECONDS: f64 = 60.0;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Tracker {
    pub version: u32,
    pub updated_at: String,
    pub needs_you: Vec<NeedYou>,
    pub focus_project_id: Option<String>,
    pub projects: Vec<Project>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct NeedYou {
    pub project_id: String,
    pub need_id: String,
    pub question: String,
    pub why: String,
    pub asked_at: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub goal: String,
    pub status: String,
    pub finished_at: Option<String>,
    pub order: i64,
    pub tasks: Vec<Task>,
    pub sessions: Vec<Session>,
    pub needs: Vec<Need>,
    pub history: Vec<HistoryEntry>,
    pub images: Vec<Image>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub done: bool,
    pub done_at: Option<String>,
    pub done_by: Option<String>,
    pub note: String,
    pub session_ids: Vec<String>,
    pub created_at: String,
    pub created_by: String,
    pub subtasks: Vec<SubTask>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SubTask {
    pub id: String,
    pub title: String,
    pub done: bool,
    pub done_at: Option<String>,
    pub done_by: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Session {
    pub session_id: String,
    pub title: String,
    pub role: String,
    pub state: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Need {
    pub id: String,
    pub question: String,
    pub why: String,
    pub asked_at: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct HistoryEntry {
    pub at: String,
    pub who: String,
    pub text: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Image {
    pub path: String,
    pub caption: String,
    pub at: String,
    pub session_id: Option<String>,
}

impl Tracker {
    pub fn parse(text: &str) -> serde_json::Result<Self> {
        serde_json::from_str(text)
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// The active projects: the focus project first, then by `order`.
    pub fn active(&self) -> Vec<&Project> {
        let mut list: Vec<&Project> = self.projects.iter().filter(|p| !p.finished()).collect();
        let focus = self.focus_project_id.as_deref();
        list.sort_by_key(|p| (Some(p.id.as_str()) != focus, p.order));
        list
    }

    /// The Shipped shelf: finished projects, the latest first.
    pub fn shipped(&self) -> Vec<&Project> {
        let mut list: Vec<&Project> = self.projects.iter().filter(|p| p.finished()).collect();
        list.sort_by(|a, b| b.finished_at.cmp(&a.finished_at).then(a.order.cmp(&b.order)));
        list
    }
}

impl Project {
    pub fn finished(&self) -> bool {
        self.status == "finished"
    }

    pub fn session(&self, id: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.session_id == id)
    }
}

/// One thing Samuel did, as SCHEMA.md's "Inbox actions".
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Tick {
        project_id: String,
        task_id: String,
        done: bool,
    },
    AddTask {
        project_id: String,
        title: String,
        parent_task_id: Option<String>,
    },
    FinishProject {
        project_id: String,
    },
    ReopenProject {
        project_id: String,
    },
    RenameTask {
        project_id: String,
        task_id: String,
        title: String,
    },
    AddProject {
        name: String,
        goal: String,
    },
    Message {
        project_id: String,
        session_id: Option<String>,
        text: String,
    },
    AnswerNeed {
        project_id: String,
        need_id: String,
        text: String,
    },
    Focus {
        project_id: String,
    },
}

impl Action {
    /// The action file's body; `at` is the ISO UTC time.
    pub fn to_json(&self, at: &str) -> Value {
        let mut v = match self {
            Action::Tick { project_id, task_id, done } => {
                json!({ "action": "tick", "project_id": project_id, "task_id": task_id, "done": done })
            }
            Action::AddTask {
                project_id,
                title,
                parent_task_id,
            } => json!({ "action": "add_task", "project_id": project_id, "title": title, "parent_task_id": parent_task_id }),
            Action::FinishProject { project_id } => json!({ "action": "finish_project", "project_id": project_id }),
            Action::ReopenProject { project_id } => json!({ "action": "reopen_project", "project_id": project_id }),
            Action::RenameTask {
                project_id,
                task_id,
                title,
            } => json!({ "action": "rename_task", "project_id": project_id, "task_id": task_id, "title": title }),
            Action::AddProject { name, goal } => json!({ "action": "add_project", "name": name, "goal": goal }),
            Action::Message {
                project_id,
                session_id,
                text,
            } => json!({ "action": "message", "project_id": project_id, "session_id": session_id, "text": text }),
            Action::AnswerNeed { project_id, need_id, text } => {
                json!({ "action": "answer_need", "project_id": project_id, "need_id": need_id, "text": text })
            }
            Action::Focus { project_id } => json!({ "action": "focus", "project_id": project_id }),
        };
        v["at"] = json!(at);
        v["by"] = json!("samuel");
        v
    }
}

/// The inbox folder of a brain folder.
pub fn inbox_dir(brain: &Path) -> PathBuf {
    brain.join("tracker").join("inbox")
}

/// The file name of an action: its time, so the script applies them in
/// the order they were made, and a random tail, so two in one millisecond
/// do not collide.
fn file_name(now: chrono::DateTime<chrono::Utc>) -> String {
    let tail = &uuid::Uuid::new_v4().simple().to_string()[..8];
    format!("{}_{tail}.json", now.format("%Y%m%dT%H%M%S%.3fZ"))
}

/// Writes one action into the inbox, atomically: a hidden temporary file
/// beside it, then a rename. Returns the file written.
pub fn write_action(brain: &Path, action: &Action) -> std::io::Result<PathBuf> {
    let now = chrono::Utc::now();
    let dir = inbox_dir(brain);
    std::fs::create_dir_all(&dir)?;
    let name = file_name(now);
    let at = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let body = serde_json::to_vec_pretty(&action.to_json(&at)).map_err(std::io::Error::other)?;
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, body)?;
    let path = dir.join(&name);
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(path)
}

/// What Samuel did that tracker.json does not show yet: shown as done in
/// the meantime, dropped once the file agrees or after `PENDING_SECONDS`.
#[derive(Debug, Default)]
pub struct Pending {
    /// (project, task or sub-task) -> (done, when sent).
    pub ticks: HashMap<(String, String), (bool, f64)>,
    /// (project, parent task or None, title, when sent).
    pub adds: Vec<(String, Option<String>, String, f64)>,
    /// project -> (finished, when sent).
    pub finish: HashMap<String, (bool, f64)>,
    /// (project, task or sub-task) -> (new title, when sent).
    pub renames: HashMap<(String, String), (String, f64)>,
}

impl Pending {
    /// Forgets what the file now shows, and what is too old.
    pub fn reconcile(&mut self, tracker: &Tracker, now: f64) {
        self.ticks
            .retain(|(p, t), (done, at)| now - *at < PENDING_SECONDS && tracker.project(p).and_then(|p| task_done(p, t)) != Some(*done));
        self.adds.retain(|(p, parent, title, at)| {
            now - *at < PENDING_SECONDS && !tracker.project(p).is_some_and(|p| has_title(p, parent.as_deref(), title))
        });
        self.renames.retain(|(p, t), (title, at)| {
            now - *at < PENDING_SECONDS && tracker.project(p).and_then(|p| task_title(p, t)) != Some(title.as_str())
        });
        self.finish
            .retain(|p, (finished, at)| now - *at < PENDING_SECONDS && tracker.project(p).map(Project::finished) != Some(*finished));
    }

    /// Whether a task or sub-task shows as done: Samuel's tick waiting for
    /// the file, else the file's.
    pub fn done(&self, project: &str, task: &str, file: bool) -> bool {
        self.ticks.get(&(project.to_owned(), task.to_owned())).map_or(file, |(d, _)| *d)
    }

    /// A task's title as Samuel renamed it, until the file has it.
    pub fn title(&self, project: &str, task: &str) -> Option<&str> {
        self.renames.get(&(project.to_owned(), task.to_owned())).map(|(t, _)| t.as_str())
    }

    pub fn waiting(&self, project: &str, task: &str) -> bool {
        self.ticks.contains_key(&(project.to_owned(), task.to_owned()))
    }
}

/// A task's or a sub-task's done state in the file.
pub fn task_done(p: &Project, id: &str) -> Option<bool> {
    p.tasks.iter().find_map(|t| {
        if t.id == id {
            Some(t.done)
        } else {
            t.subtasks.iter().find(|s| s.id == id).map(|s| s.done)
        }
    })
}

/// A task's or a sub-task's title in the file.
pub fn task_title<'a>(p: &'a Project, id: &str) -> Option<&'a str> {
    p.tasks.iter().find_map(|t| {
        if t.id == id {
            Some(t.title.as_str())
        } else {
            t.subtasks.iter().find(|s| s.id == id).map(|s| s.title.as_str())
        }
    })
}

fn has_title(p: &Project, parent: Option<&str>, title: &str) -> bool {
    match parent {
        None => p.tasks.iter().any(|t| t.title == title),
        Some(parent) => p
            .tasks
            .iter()
            .find(|t| t.id == parent)
            .is_some_and(|t| t.subtasks.iter().any(|s| s.title == title)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Tracker {
        Tracker::parse(
            r#"{
              "version": 1, "updated_at": "2026-12-17T18:00:00Z", "focus_project_id": "b",
              "needs_you": [ { "project_id": "a", "need_id": "n_1", "question": "Q?", "why": "W", "asked_at": "x" } ],
              "projects": [
                { "id": "a", "name": "A", "status": "active", "order": 10,
                  "tasks": [ { "id": "t_1", "title": "One", "done": false,
                               "subtasks": [ { "id": "t_1.1", "title": "Sub", "done": true } ] } ] },
                { "id": "b", "name": "B", "status": "active", "order": 20, "future_field": 3 },
                { "id": "c", "name": "C", "status": "finished", "finished_at": "2026-12-01T00:00:00Z", "order": 5 }
              ]
            }"#,
        )
        .expect("the sample parses")
    }

    #[test]
    fn focus_first_then_order_and_finished_on_the_shelf() {
        let t = sample();
        let active: Vec<&str> = t.active().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(active, ["b", "a"]);
        assert_eq!(t.shipped().iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c"]);
        assert_eq!(t.needs_you.len(), 1);
        assert_eq!(t.project("a").map(|p| p.tasks[0].subtasks.len()), Some(1));
    }

    #[test]
    fn actions_have_the_schema_shapes() {
        let at = "2026-12-17T18:00:00Z";
        let tick = Action::Tick {
            project_id: "a".into(),
            task_id: "t_1.1".into(),
            done: false,
        }
        .to_json(at);
        assert_eq!(
            tick,
            json!({ "action": "tick", "project_id": "a", "task_id": "t_1.1", "done": false, "at": at, "by": "samuel" })
        );
        let add = Action::AddTask {
            project_id: "a".into(),
            title: "New".into(),
            parent_task_id: None,
        }
        .to_json(at);
        assert_eq!(add["parent_task_id"], Value::Null);
        assert_eq!(add["action"], "add_task");
        let msg = Action::Message {
            project_id: "a".into(),
            session_id: Some("local_x".into()),
            text: "hi".into(),
        }
        .to_json(at);
        assert_eq!(
            (msg["action"].as_str(), msg["session_id"].as_str()),
            (Some("message"), Some("local_x"))
        );
        assert_eq!(
            Action::FinishProject { project_id: "a".into() }.to_json(at)["action"],
            "finish_project"
        );
        assert_eq!(
            Action::ReopenProject { project_id: "a".into() }.to_json(at)["action"],
            "reopen_project"
        );
        assert_eq!(Action::Focus { project_id: "a".into() }.to_json(at)["action"], "focus");
        let rename = Action::RenameTask {
            project_id: "a".into(),
            task_id: "t_1.1".into(),
            title: "Better".into(),
        }
        .to_json(at);
        assert_eq!(
            rename,
            json!({ "action": "rename_task", "project_id": "a", "task_id": "t_1.1", "title": "Better", "at": at, "by": "samuel" })
        );
        let add = Action::AddProject {
            name: "Bees".into(),
            goal: String::new(),
        }
        .to_json(at);
        assert_eq!((add["action"].as_str(), add["name"].as_str()), (Some("add_project"), Some("Bees")));
        let answer = Action::AnswerNeed {
            project_id: "a".into(),
            need_id: "n_1".into(),
            text: "yes".into(),
        }
        .to_json(at);
        assert_eq!((answer["need_id"].as_str(), answer["by"].as_str()), (Some("n_1"), Some("samuel")));
    }

    #[test]
    fn an_action_lands_whole_in_the_inbox_and_nothing_else_is_written() {
        let brain = std::env::temp_dir().join(format!("aurora-tracker-inbox-{}", uuid::Uuid::new_v4().simple()));
        let a = write_action(&brain, &Action::Focus { project_id: "a".into() }).expect("written");
        let b = write_action(&brain, &Action::Focus { project_id: "b".into() }).expect("written");
        assert_ne!(a, b);
        let names: Vec<String> = std::fs::read_dir(inbox_dir(&brain))
            .expect("the inbox")
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect();
        assert_eq!(names.len(), 2, "no temporary file left: {names:?}");
        assert!(names.iter().all(|n| n.ends_with(".json") && !n.starts_with('.')));
        let body: Value = serde_json::from_slice(&std::fs::read(&a).expect("read")).expect("json");
        assert_eq!((body["action"].as_str(), body["by"].as_str()), (Some("focus"), Some("samuel")));
        assert!(!brain.join("tracker").join("tracker.json").exists());
        let _ = std::fs::remove_dir_all(&brain);
    }

    #[test]
    fn a_tick_shows_until_the_file_agrees() {
        let mut t = sample();
        let mut pending = Pending::default();
        pending.ticks.insert(("a".into(), "t_1".into()), (true, 0.0));
        pending.adds.push(("a".into(), Some("t_1".into()), "Second".into(), 0.0));
        pending.reconcile(&t, 1.0);
        assert!(pending.done("a", "t_1", false), "shown done before the file says so");
        assert_eq!(pending.adds.len(), 1);
        // the script applied both
        t.projects[0].tasks[0].done = true;
        t.projects[0].tasks[0].subtasks.push(SubTask {
            id: "t_1.2".into(),
            title: "Second".into(),
            ..Default::default()
        });
        pending.reconcile(&t, 2.0);
        assert!(pending.ticks.is_empty() && pending.adds.is_empty());
        // one the file never confirms is dropped after a minute
        pending.ticks.insert(("a".into(), "t_1.1".into()), (false, 0.0));
        pending.renames.insert(("a".into(), "t_1.1".into()), ("Sub renamed".into(), 0.0));
        pending.reconcile(&t, 3.0);
        assert_eq!(pending.title("a", "t_1.1"), Some("Sub renamed"));
        pending.reconcile(&t, PENDING_SECONDS + 1.0);
        assert!(!pending.waiting("a", "t_1.1"));
        assert_eq!(pending.title("a", "t_1.1"), None, "a rename the file never took is dropped");
        assert!(pending.done("a", "t_1.1", true));
    }
}
