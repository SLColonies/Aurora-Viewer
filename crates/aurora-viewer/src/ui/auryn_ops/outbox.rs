//! Auryn's files: the manifests Auryn drops in auryn/brain/outbox/*.json,
//! `{id, caption, files: [{path, kind}], created_at}`. Pictures open in the
//! overlay's viewer; audio and video come later.

use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Default, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Manifest {
    pub id: String,
    pub caption: String,
    pub files: Vec<OutFile>,
    pub created_at: String,
}

#[derive(Deserialize, Default, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct OutFile {
    pub path: String,
    /// image, audio, video…; guessed from the extension when missing.
    pub kind: String,
}

const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp", "tga"];

impl OutFile {
    pub fn is_image(&self) -> bool {
        if !self.kind.is_empty() {
            return self.kind.eq_ignore_ascii_case("image");
        }
        Path::new(&self.path)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| IMAGE_EXT.iter().any(|x| e.eq_ignore_ascii_case(x)))
    }

    /// The file's path: absolute as given, or relative to the outbox.
    pub fn resolve(&self, outbox: &Path) -> PathBuf {
        let p = PathBuf::from(&self.path);
        if p.is_absolute() { p } else { outbox.join(p) }
    }
}

impl Manifest {
    pub fn parse(text: &str) -> Option<Self> {
        let m: Self = serde_json::from_str(text).ok()?;
        (!m.id.is_empty()).then_some(m)
    }

    pub fn images(&self) -> impl Iterator<Item = &OutFile> {
        self.files.iter().filter(|f| f.is_image())
    }
}

/// The manifests in `dir`, oldest first (by `created_at`, then id). A file
/// that does not read (being written, not a manifest) is skipped: the next
/// scan reads it.
pub fn scan(dir: &Path) -> Vec<Manifest> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<Manifest> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| std::fs::read_to_string(&p).ok())
        .filter_map(|t| Manifest::parse(&t))
        .collect();
    sort(&mut out);
    out
}

pub fn sort(list: &mut [Manifest]) {
    list.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
}

/// The newest modification time among `dir`'s JSON files and the folder
/// itself: a cheap check of whether to scan again.
pub fn stamp(dir: &Path) -> Option<std::time::SystemTime> {
    let mut newest = std::fs::metadata(dir).and_then(|m| m.modified()).ok()?;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
            newest = newest.max(t);
        }
    }
    Some(newest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_manifest() {
        let m = Manifest::parse(
            r#"{"id":"m1","caption":"Card v3","files":[{"path":"card.jpg","kind":"image"},{"path":"a.ogg","kind":"audio"},{"path":"b.PNG"}],"created_at":"2026-12-10T10:00:00Z"}"#,
        )
        .expect("manifest");
        assert_eq!(m.images().count(), 2);
        assert_eq!(m.files[0].resolve(Path::new("/out")), PathBuf::from("/out/card.jpg"));
        assert_eq!(
            OutFile {
                path: "/abs/x.png".into(),
                kind: String::new()
            }
            .resolve(Path::new("/out")),
            PathBuf::from("/abs/x.png")
        );
    }

    #[test]
    fn refuses_what_is_not_a_manifest() {
        assert!(Manifest::parse("{}").is_none());
        assert!(Manifest::parse("[1,2]").is_none());
        assert!(Manifest::parse("{\"id\":").is_none());
    }

    #[test]
    fn scans_a_folder_oldest_first() {
        let dir = std::env::temp_dir().join(format!("auryn-outbox-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("b.json"), r#"{"id":"b","created_at":"2026-12-10T12:00:00Z"}"#).expect("write");
        std::fs::write(dir.join("a.json"), r#"{"id":"a","created_at":"2026-12-10T09:00:00Z"}"#).expect("write");
        std::fs::write(dir.join("half.json"), r#"{"id":"#).expect("write");
        std::fs::write(dir.join("notes.txt"), "x").expect("write");
        let ids: Vec<String> = scan(&dir).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["a", "b"]);
        assert!(stamp(&dir).is_some());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(scan(&dir).is_empty());
    }
}
