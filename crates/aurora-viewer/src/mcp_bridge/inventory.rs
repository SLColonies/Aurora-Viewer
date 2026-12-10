//! Agent inventory through MCP: folder paths (resolve one, or name an item's),
//! and moving items to the Trash with the move read back.
//!
//! `inventory_delete` moves items to the Trash exactly as the inventory
//! window's Delete does with confirmation off (`rules::move_selection` into the
//! Trash folder, then `edit_inventory`), never a purge, and answers once the
//! items' parent is the Trash.

use super::*;
use crate::world::inventory::actions as rules;

/// How long a move to the Trash may take to show.
const TRASH_DEADLINE: Duration = Duration::from_secs(15);

pub(super) struct PendingTrash {
    items: Vec<(Uuid, String)>,
    trash: Uuid,
    started: Instant,
    reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>,
}

pub(super) struct PendingInvRename {
    id: Uuid,
    name: String,
    started: Instant,
    deadline: Duration,
    reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>,
}

impl App {
    /// "/My Inventory/Objects/My Build" (the first segment may
    /// be the root's own name, or left out) to that folder: exact names, the
    /// agent's inventory only, an error naming the segment that does not
    /// resolve or is ambiguous. Never a silent fallback to the root.
    pub(super) fn resolve_inventory_path(&self, path: &str) -> Result<Uuid, McpError> {
        let inv = &self.world.inventory;
        let mut here = inv.root;
        let mut segments: Vec<&str> = path.split('/').map(str::trim).filter(|s| !s.is_empty()).collect();
        if let Some(root) = inv.folders.get(&inv.root)
            && segments.first().is_some_and(|s| *s == root.info.name)
        {
            segments.remove(0);
        }
        let mut walked = String::new();
        for seg in segments {
            let children: Vec<Uuid> = inv
                .folders
                .get(&here)
                .map(|parent| {
                    parent
                        .children
                        .iter()
                        .filter_map(|id| inv.folders.get(id))
                        .filter(|f| !f.library && f.info.parent == here && f.info.name == seg)
                        .map(|f| f.info.id)
                        .collect()
                })
                .unwrap_or_default();
            walked.push('/');
            walked.push_str(seg);
            match children[..] {
                [one] => here = one,
                [] => {
                    return Err(McpError::InvalidParams(format!(
                        "no folder '{seg}' at '{walked}' (inventory_browse the parent to see its folders)"
                    )));
                }
                _ => {
                    return Err(McpError::InvalidParams(format!(
                        "{} folders are named '{seg}' at '{walked}': browse by folder UUID instead",
                        children.len()
                    )));
                }
            }
        }
        Ok(here)
    }

    /// The folder path of an inventory folder, from the root ("/My Inventory/...").
    pub(super) fn inventory_folder_path(&self, folder: Uuid) -> String {
        let inv = &self.world.inventory;
        let mut names = Vec::new();
        let mut here = folder;
        for _ in 0..64 {
            let Some(f) = inv.folders.get(&here) else { break };
            names.push(f.info.name.clone());
            if f.info.parent.is_nil() || f.info.id == inv.root {
                break;
            }
            here = f.info.parent;
        }
        names.reverse();
        format!("/{}", names.join("/"))
    }

    /// inventory_delete: to the Trash (never purged), read back.
    pub(super) fn start_mcp_inventory_delete(&mut self, item_ids: Vec<Uuid>, reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>) {
        let inv = &self.world.inventory;
        if item_ids.is_empty() {
            let _ = reply_tx.send(Err(McpError::InvalidParams("give item_ids".into())));
            return;
        }
        let Some(trash) = rules::system(inv, 14) else {
            let _ = reply_tx.send(Err(McpError::Internal("no Trash folder found".into())));
            return;
        };
        let mut items = Vec::new();
        for id in &item_ids {
            let Some(it) = inv.items.get(id) else {
                let _ = reply_tx.send(Err(McpError::InvalidParams(format!(
                    "no item {id} in your inventory (folders are not deleted by this tool)"
                ))));
                return;
            };
            if inv.folders.get(&it.parent).is_some_and(|f| f.library) {
                let _ = reply_tx.send(Err(McpError::PermissionDenied(format!("'{}' is in the Library", it.name))));
                return;
            }
            if it.parent == trash {
                let _ = reply_tx.send(Err(McpError::InvalidParams(format!(
                    "'{}' is already in the Trash (this tool never purges)",
                    it.name
                ))));
                return;
            }
            items.push((*id, it.name.clone()));
        }
        // worn attachments and protected system items are refused, as in the window
        let worn = self.world.outfit_attachment_items();
        let protected = HashSet::new();
        let change = match rules::move_selection(inv, &item_ids, trash, &protected, &worn) {
            Ok(change) => change,
            Err(reason) => {
                let _ = reply_tx.send(Err(McpError::PermissionDenied(reason)));
                return;
            }
        };
        self.edit_inventory(change, false, Uuid::nil());
        self.mcp_bridge.pending_trash.push_back(PendingTrash {
            items,
            trash,
            started: Instant::now(),
            reply_tx,
        });
    }

    pub(super) fn poll_mcp_inventory_delete(&mut self) {
        let now = Instant::now();
        let pending = std::mem::take(&mut self.mcp_bridge.pending_trash);
        for p in pending {
            let moved = p
                .items
                .iter()
                .all(|(id, _)| self.world.inventory.items.get(id).is_some_and(|it| it.parent == p.trash));
            if moved {
                let names: Vec<&str> = p.items.iter().map(|(_, n)| n.as_str()).collect();
                let _ = p.reply_tx.send(Ok(ViewerResponse::Json(json!({
                    "ok": true,
                    "verified": true,
                    "moved_to_trash": names,
                    "trash_folder_id": p.trash.to_string(),
                    "note": "in the Trash, not purged: it can be restored from there",
                }))));
            } else if now.duration_since(p.started) > TRASH_DEADLINE {
                let _ = p.reply_tx.send(Err(McpError::Internal(
                    "timed out: the move to the Trash was sent but the items never showed there".into(),
                )));
            } else {
                self.mcp_bridge.pending_trash.push_back(p);
            }
        }
    }

    pub(super) fn start_mcp_inventory_rename(
        &mut self,
        id: Uuid,
        name: String,
        description: Option<String>,
        timeout_ms: u64,
        reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>,
    ) {
        let inv = &self.world.inventory;
        if !rules::renameable(inv, id) {
            let _ = reply_tx.send(Err(McpError::PermissionDenied(
                "item/folder cannot be renamed (system, library, or missing modify permission)".into(),
            )));
            return;
        }
        let clean = match rules::clean_name(&name) {
            Ok(n) => n,
            Err(e) => {
                let _ = reply_tx.send(Err(McpError::InvalidParams(e)));
                return;
            }
        };
        let mut map = aurora_llsd::Map::new();
        map.insert("name".into(), aurora_llsd::Llsd::String(clean.clone()));
        if let Some(desc) = description
            && inv.items.contains_key(&id)
        {
            map.insert("desc".into(), aurora_llsd::Llsd::String(desc));
        }
        let change = match rules::patch(inv, id, aurora_llsd::Llsd::Map(map)) {
            Ok(c) => c,
            Err(e) => {
                let _ = reply_tx.send(Err(McpError::InvalidParams(e)));
                return;
            }
        };
        self.edit_inventory(change, false, Uuid::nil());
        self.mcp_bridge.pending_inv_renames.push_back(PendingInvRename {
            id,
            name: clean,
            started: Instant::now(),
            deadline: Duration::from_millis(timeout_ms.clamp(500, 20_000)),
            reply_tx,
        });
    }

    pub(super) fn poll_mcp_inventory_rename(&mut self) {
        let now = Instant::now();
        for p in std::mem::take(&mut self.mcp_bridge.pending_inv_renames) {
            if rules::name(&self.world.inventory, p.id) == p.name {
                let _ = p.reply_tx.send(Ok(ViewerResponse::Json(json!({
                    "ok": true,
                    "verified": true,
                    "id": p.id.to_string(),
                    "name": p.name,
                }))));
            } else if now.duration_since(p.started) >= p.deadline {
                let _ = p.reply_tx.send(Err(McpError::Timeout(p.deadline.as_millis() as u64)));
            } else {
                self.mcp_bridge.pending_inv_renames.push_back(p);
            }
        }
    }

    pub(super) fn handle_mcp_inventory_copy(
        &mut self,
        ids: Vec<Uuid>,
        target_folder_id: Option<Uuid>,
        target_folder_path: Option<String>,
        as_links: bool,
    ) -> Result<ViewerResponse, McpError> {
        let target = match (target_folder_id, target_folder_path.as_deref()) {
            (Some(fid), _) => {
                if !self.world.inventory.folders.contains_key(&fid) {
                    return Err(McpError::InvalidParams(format!("no folder {fid} in inventory")));
                }
                fid
            }
            (None, Some(path)) => self.resolve_inventory_path(path)?,
            (None, None) => {
                return Err(McpError::InvalidParams("provide target_folder_id or target_folder_path".into()));
            }
        };
        let worn = self.world.outfit_attachment_items();
        let change = rules::paste(&self.world.inventory, &ids, target, false, as_links, &HashSet::new(), &worn)
            .map_err(McpError::PermissionDenied)?;
        self.edit_inventory(change, false, Uuid::nil());
        Ok(ViewerResponse::Json(json!({
            "ok": true,
            "copied_count": ids.len(),
            "target_folder_id": target.to_string(),
            "target_path": self.inventory_folder_path(target),
            "as_links": as_links,
        })))
    }
}

/// How long an inventory edit (a move, a new folder, a listing) may take to show.
const EDIT_DEADLINE: Duration = Duration::from_secs(20);
/// After the window's mutation ended, how long its result may still take to arrive.
const EDIT_SETTLE: Duration = Duration::from_secs(3);

/// An inventory edit sent as the inventory window sends it, answered once the
/// inventory shows it.
pub(in crate::app) struct PendingInventory {
    what: &'static str,
    /// Each id must have exactly this parent.
    parents: Vec<(Uuid, Uuid)>,
    /// Each id must exist somewhere under this folder.
    under: Vec<(Uuid, Uuid)>,
    /// The folder the answer is about (the new folder, the listing, the destination).
    folder: Uuid,
    request: Option<Uuid>,
    ended: Option<Instant>,
    started: Instant,
    reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>,
    extra: Value,
}

impl McpBridge {
    /// The inventory window's mutation `request` answered: AIS gives new
    /// folders ids of its own (`Reply::created`, planned id to real id), so a
    /// read-back waiting on a planned id follows it to the real one.
    pub(in crate::app) fn inventory_created(&mut self, request: Uuid, created: &HashMap<Uuid, Uuid>) {
        if created.is_empty() {
            return;
        }
        let real = |id: &mut Uuid| {
            if let Some(r) = created.get(id) {
                *id = *r;
            }
        };
        for p in self.pending_inventory.iter_mut().filter(|p| p.request == Some(request)) {
            for (a, b) in p.parents.iter_mut().chain(p.under.iter_mut()) {
                real(a);
                real(b);
            }
            real(&mut p.folder);
            if let Some(extra) = p.extra.as_object_mut() {
                for v in extra.values_mut() {
                    if let Some(id) = v.as_str().and_then(|s| Uuid::parse_str(s).ok())
                        && let Some(r) = created.get(&id)
                    {
                        *v = json!(r.to_string());
                    }
                }
            }
        }
    }
}

impl App {
    /// Send a mutation through the inventory window's own path (the listings
    /// guard, then the edit), with its read-back queued. Refused while another
    /// inventory edit is in flight, as the window refuses it.
    fn submit_mcp_inventory_edit(&mut self, change: aurora_net::inventory::operations::Mutation, mut pending: PendingInventory) {
        if self.inventory_ui.pending.is_some() {
            let _ = pending.reply_tx.send(Err(McpError::Internal(
                "another inventory change is still in flight: try again in a few seconds".into(),
            )));
            return;
        }
        self.edit_inventory(change, false, Uuid::nil());
        let Some(request) = self.inventory_ui.pending else {
            let message = std::mem::take(&mut self.inventory_ui.message);
            let _ = pending.reply_tx.send(Err(McpError::Internal(if message.is_empty() {
                "the change was not sent (a Marketplace listings question may be waiting in its window)".into()
            } else {
                message
            })));
            return;
        };
        pending.request = Some(request);
        self.mcp_bridge.pending_inventory.push_back(pending);
    }

    fn inventory_folder_json(&self, folder: Uuid) -> Value {
        let inv = &self.world.inventory;
        let f = inv.folders.get(&folder);
        json!({
            "id": folder.to_string(),
            "name": f.map(|f| f.info.name.clone()),
            "path": self.inventory_folder_path(folder),
            "folders": f.map(|f| f.children.len()),
            "items": f.map(|f| f.items.len()),
        })
    }

    pub(super) fn poll_mcp_inventory_edits(&mut self) {
        let now = Instant::now();
        let pending = std::mem::take(&mut self.mcp_bridge.pending_inventory);
        for mut p in pending {
            let inv = &self.world.inventory;
            let done = p.parents.iter().all(|(id, parent)| rules::parent(inv, *id) == Some(*parent))
                && p.under.iter().all(|(id, folder)| rules::under(inv, *id, *folder));
            if p.ended.is_none() && self.inventory_ui.pending != p.request {
                p.ended = Some(now);
            }
            if done {
                let mut answer = json!({
                    "ok": true,
                    "verified": true,
                    "action": p.what,
                    "folder": self.inventory_folder_json(p.folder),
                });
                if let (Some(a), Some(extra)) = (answer.as_object_mut(), p.extra.as_object()) {
                    a.extend(extra.clone());
                }
                let _ = p.reply_tx.send(Ok(ViewerResponse::Json(answer)));
            } else if now.duration_since(p.started) > EDIT_DEADLINE || p.ended.is_some_and(|t| now.duration_since(t) > EDIT_SETTLE) {
                let message = self.inventory_ui.message.clone();
                let _ = p.reply_tx.send(Err(McpError::Internal(format!(
                    "{}: sent, but the inventory never showed it{}",
                    p.what,
                    if message.is_empty() {
                        String::new()
                    } else {
                        format!(" ({message})")
                    }
                ))));
            } else {
                self.mcp_bridge.pending_inventory.push_back(p);
            }
        }
    }

    /// inventory_to_marketplace: the inventory menu's "Copy / Move to
    /// Marketplace Listings" (`rules::marketplace`, the same plan the menu
    /// submits): a new listing folder, nothing listed.
    pub(super) fn start_mcp_inventory_to_marketplace(
        &mut self,
        id: Uuid,
        copy: bool,
        reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>,
    ) {
        use aurora_net::inventory::operations::Operation;
        let inv = &self.world.inventory;
        let is_folder = inv.folders.contains_key(&id);
        if !is_folder && !inv.items.contains_key(&id) {
            let _ = reply_tx.send(Err(McpError::InvalidParams(format!(
                "no item or folder {id} in your inventory (inventory_search finds items, inventory_browse folders)"
            ))));
            return;
        }
        if rules::library(inv, id) {
            let _ = reply_tx.send(Err(McpError::PermissionDenied("it is in the Library".into())));
            return;
        }
        if !self.inventory_ui.merchant {
            // the menu greys these out until the merchant status is known
            if self.listings_ui.data.initialize() {
                self.send(NetCommand::RequestMerchantStatus);
            }
            let _ = reply_tx.send(Err(McpError::PermissionDenied(
                "not known as a merchant yet: open floater marketplace_listings, let it load, then try again".into(),
            )));
            return;
        }
        let worn: HashSet<Uuid> = crate::ui::appearance::items::worn_labels(&self.world).into_keys().collect();
        let change = match rules::marketplace(inv, &[id], copy, &self.settings.inventory.protected, &worn) {
            Ok(change) => change,
            Err(reason) => {
                let _ = reply_tx.send(Err(McpError::InvalidParams(reason)));
                return;
            }
        };
        let root = rules::system(inv, 53).or_else(|| {
            change.operations.iter().find_map(|op| match op {
                Operation::Folder { id, type_default: 53, .. } => Some(*id),
                _ => None,
            })
        });
        let listing = root.and_then(|root| {
            change.operations.iter().find_map(|op| match op {
                Operation::Folder { id, parent, .. } if *parent == root => Some(*id),
                _ => None,
            })
        });
        let (Some(root), Some(listing)) = (root, listing) else {
            let _ = reply_tx.send(Err(McpError::Internal("the plan made no listing folder".into())));
            return;
        };
        let name = rules::name(inv, id);
        let mut under = Vec::new();
        if !copy {
            under.push((id, listing));
        }
        let pending = PendingInventory {
            what: if copy {
                "copied to Marketplace Listings"
            } else {
                "moved to Marketplace Listings"
            },
            parents: vec![(listing, root)],
            under,
            folder: listing,
            request: None,
            ended: None,
            started: Instant::now(),
            reply_tx,
            extra: json!({
                "source_id": id.to_string(),
                "source_name": name,
                "source_kind": if is_folder { "folder" } else { "item" },
                "mode": if copy { "copy" } else { "move" },
                "listing_folder_id": listing.to_string(),
                "marketplace_listings_id": root.to_string(),
                "note": "a listing folder only: nothing is listed until it is associated and listed in the Marketplace listings window",
            }),
        };
        self.submit_mcp_inventory_edit(change, pending);
    }

    /// inventory_move: into a folder, as a drag in the inventory window does
    /// (`rules::move_selection`). Never into or out of Marketplace Listings
    /// (inventory_to_marketplace stages a listing), nor into the Trash
    /// (inventory_delete).
    pub(super) fn start_mcp_inventory_move(
        &mut self,
        ids: Vec<Uuid>,
        folder: Uuid,
        reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>,
    ) {
        let inv = &self.world.inventory;
        let refuse = |reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>, e: McpError| {
            let _ = reply_tx.send(Err(e));
        };
        if !inv.folders.contains_key(&folder) {
            return refuse(reply_tx, McpError::InvalidParams(format!("no folder {folder} in your inventory")));
        }
        if rules::in_type(inv, folder, 14) {
            return refuse(reply_tx, McpError::InvalidParams("that is the Trash: use inventory_delete".into()));
        }
        if rules::in_type(inv, folder, 53) {
            return refuse(
                reply_tx,
                McpError::PermissionDenied("Marketplace Listings: use inventory_to_marketplace, which stages a listing".into()),
            );
        }
        let mut names = Vec::new();
        for id in &ids {
            if !inv.folders.contains_key(id) && !inv.items.contains_key(id) {
                return refuse(
                    reply_tx,
                    McpError::InvalidParams(format!("no item or folder {id} in your inventory")),
                );
            }
            if rules::library(inv, *id) {
                return refuse(
                    reply_tx,
                    McpError::PermissionDenied(format!("'{}' is in the Library", rules::name(inv, *id))),
                );
            }
            if rules::in_type(inv, *id, 53) {
                return refuse(
                    reply_tx,
                    McpError::PermissionDenied(format!(
                        "'{}' is in Marketplace Listings: move it in that window",
                        rules::name(inv, *id)
                    )),
                );
            }
            names.push(rules::name(inv, *id));
        }
        let worn: HashSet<Uuid> = crate::ui::appearance::items::worn_labels(&self.world).into_keys().collect();
        let change = match rules::move_selection(inv, &ids, folder, &self.settings.inventory.protected, &worn) {
            Ok(change) => change,
            Err(reason) => return refuse(reply_tx, McpError::PermissionDenied(reason)),
        };
        if change.operations.is_empty() && change.copies.is_empty() {
            let _ = reply_tx.send(Ok(ViewerResponse::Json(json!({
                "ok": true,
                "verified": true,
                "action": "moved",
                "note": "already there: nothing to move",
                "folder": self.inventory_folder_json(folder),
            }))));
            return;
        }
        let pending = PendingInventory {
            what: "moved",
            parents: ids.iter().map(|id| (*id, folder)).collect(),
            under: Vec::new(),
            folder,
            request: None,
            ended: None,
            started: Instant::now(),
            reply_tx,
            extra: json!({ "moved": names }),
        };
        self.submit_mcp_inventory_edit(change, pending);
    }

    /// inventory_create_folder: the inventory menu's New Folder
    /// (`rules::create_folder`) with a name of ours.
    pub(super) fn start_mcp_inventory_create_folder(
        &mut self,
        name: String,
        parent: Option<Uuid>,
        reply_tx: oneshot::Sender<Result<ViewerResponse, McpError>>,
    ) {
        use aurora_net::inventory::operations::Operation;
        let inv = &self.world.inventory;
        let parent = parent.unwrap_or(inv.root);
        if parent.is_nil() || !inv.folders.contains_key(&parent) {
            let _ = reply_tx.send(Err(McpError::InvalidParams(format!("no folder {parent} in your inventory"))));
            return;
        }
        if !rules::destination(inv, parent) || rules::in_type(inv, parent, 53) {
            let _ = reply_tx.send(Err(McpError::PermissionDenied(
                "that folder cannot receive a new folder here (Library, Trash, My Outfits or Marketplace Listings)".into(),
            )));
            return;
        }
        let change = match rules::create_folder(parent, &name) {
            Ok(change) => change,
            Err(reason) => {
                let _ = reply_tx.send(Err(McpError::InvalidParams(reason)));
                return;
            }
        };
        let Some(id) = change.operations.iter().find_map(|op| match op {
            Operation::Folder { id, .. } => Some(*id),
            _ => None,
        }) else {
            let _ = reply_tx.send(Err(McpError::Internal("no folder in the plan".into())));
            return;
        };
        let pending = PendingInventory {
            what: "folder created",
            parents: vec![(id, parent)],
            under: Vec::new(),
            folder: id,
            request: None,
            ended: None,
            started: Instant::now(),
            reply_tx,
            extra: json!({ "folder_id": id.to_string(), "parent_id": parent.to_string() }),
        };
        self.submit_mcp_inventory_edit(change, pending);
    }
}
