// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/llfloaterperms.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! Per-type next-owner defaults. LLFloaterPermsDefault::onCommitCopy
//! (indra/newview/llfloaterperms.cpp) requires transfer whenever copy is off.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextOwner {
    pub modify: bool,
    pub copy: bool,
    pub transfer: bool,
    /// Missing values inherit the legacy common sharing preferences.
    #[serde(default)]
    pub share_group: Option<bool>,
    #[serde(default)]
    pub everyone_copy: Option<bool>,
}
impl NextOwner {
    pub fn mask(self) -> u32 {
        use aurora_net::build::perm;
        perm::MOVE
            | if self.modify { perm::MODIFY } else { 0 }
            | if self.copy { perm::COPY } else { 0 }
            | if self.transfer || !self.copy { perm::TRANSFER } else { 0 }
    }
}

// Missing rows inherit the old common preferences, including saved custom
// values. Editing one row cannot reset another type during migration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ByType {
    pub texture: Option<NextOwner>,
    pub sound: Option<NextOwner>,
    pub animation: Option<NextOwner>,
    pub mesh: Option<NextOwner>,
    pub material: Option<NextOwner>,
}
impl ByType {
    pub fn get(&self, kind: Kind) -> Option<NextOwner> {
        match kind {
            Kind::Texture => self.texture,
            Kind::Sound => self.sound,
            Kind::Animation => self.animation,
            Kind::Mesh => self.mesh,
            Kind::Material => self.material,
            // a photo gives every right to the next owner (saveTexture)
            Kind::Snapshot => None,
        }
    }
    pub fn set(&mut self, kind: Kind, row: NextOwner) {
        let slot = match kind {
            Kind::Texture => &mut self.texture,
            Kind::Sound => &mut self.sound,
            Kind::Animation => &mut self.animation,
            Kind::Mesh => &mut self.mesh,
            Kind::Material => &mut self.material,
            Kind::Snapshot => return,
        };
        *slot = Some(row);
    }
}
impl Preferences {
    pub fn next_owner_for(&self, kind: Kind) -> NextOwner {
        self.permissions_by_type.get(kind).unwrap_or(NextOwner {
            modify: self.next_modify,
            copy: self.next_copy,
            transfer: self.next_transfer,
            share_group: None,
            everyone_copy: None,
        })
    }
    pub fn permissions_for(&self, kind: Kind) -> Permissions {
        use aurora_net::build::perm;
        let row = self.next_owner_for(kind);
        Permissions {
            next_owner: row.mask(),
            group: if row.share_group.unwrap_or(self.share_group) {
                perm::COPY | perm::MOVE | perm::MODIFY
            } else {
                0
            },
            everyone: if row.everyone_copy.unwrap_or(self.everyone_copy) {
                perm::COPY
            } else {
                0
            },
        }
    }
}

/// The upload types that carry their own row (a photo has none).
pub const UPLOAD_KINDS: [Kind; 5] = [Kind::Texture, Kind::Sound, Kind::Animation, Kind::Mesh, Kind::Material];

/// A change of some rights of an upload row, for MCP (`asset_upload`
/// action `permissions`): the keys left out keep the row's value. The row
/// written is the one the Upload window's permission panel writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct RowChange {
    pub copy: Option<bool>,
    pub modify: Option<bool>,
    pub transfer: Option<bool>,
    pub share_group: Option<bool>,
    pub everyone_copy: Option<bool>,
}

impl RowChange {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn apply(&self, prefs: &mut Preferences, kind: Kind) {
        let mut row = prefs.next_owner_for(kind);
        row.copy = self.copy.unwrap_or(row.copy);
        row.modify = self.modify.unwrap_or(row.modify);
        row.transfer = self.transfer.unwrap_or(row.transfer);
        // LLFloaterPermsDefault::onCommitCopy: no copy means transfer
        if !row.copy {
            row.transfer = true;
        }
        if let Some(group) = self.share_group {
            row.share_group = Some(group);
        }
        if let Some(everyone) = self.everyone_copy {
            row.everyone_copy = Some(everyone);
        }
        prefs.permissions_by_type.set(kind, row);
    }
}

#[cfg(test)]
mod row_change_tests {
    use super::*;
    use aurora_net::build::perm;

    #[test]
    fn a_change_sets_only_its_keys_and_only_its_row() {
        let mut prefs = Preferences::default();
        let before = prefs.permissions_for(Kind::Texture);
        RowChange {
            copy: Some(true),
            modify: Some(true),
            ..RowChange::default()
        }
        .apply(&mut prefs, Kind::Mesh);
        let mesh = prefs.permissions_for(Kind::Mesh);
        assert_eq!(mesh.next_owner, perm::MOVE | perm::MODIFY | perm::COPY | perm::TRANSFER);
        assert_eq!((mesh.group, mesh.everyone), (0, 0));
        assert_eq!(prefs.permissions_for(Kind::Texture), before);
    }

    #[test]
    fn no_copy_keeps_transfer_and_sharing_follows() {
        let mut prefs = Preferences::default();
        RowChange {
            copy: Some(false),
            transfer: Some(false),
            share_group: Some(true),
            everyone_copy: Some(true),
            ..RowChange::default()
        }
        .apply(&mut prefs, Kind::Sound);
        let sound = prefs.permissions_for(Kind::Sound);
        assert_ne!(sound.next_owner & perm::TRANSFER, 0);
        assert_eq!(sound.next_owner & perm::COPY, 0);
        assert_eq!(sound.group, perm::COPY | perm::MOVE | perm::MODIFY);
        assert_eq!(sound.everyone, perm::COPY);
        assert!(RowChange::default().is_empty());
    }
}
