//! `trash`: what is in O2 Cloud's trash, and bringing it back or deleting
//! it for good (one by one, or all of it).
//!
//! What O2 Cloud does, tried on a real account: the trash lists the
//! folders and files moved there, each with the time it was, but not
//! where it was, nor what is inside a trashed folder (restoring the folder
//! brings that back too). A folder comes back renamed `name (1)` when its
//! parent has a folder of that name again; a file comes back next to one
//! of the same name. Deleting for good is dangerous: the requests delete
//! whatever the IDs are, in the trash or not, so only what the trash lists
//! right then, and isn't in use, is sent.

use std::collections::{HashMap, HashSet};

use super::{can_ask, format_date, format_date_iso, print_json, resolve_path};
use crate::api::{O2Client, TrashItem, TrashKind, TrashListing, TRASH_CHUNK};
use crate::config::AuthConfig;
use crate::error::O2Error;
use crate::util::format_size;

/// Which kind of item an ID given on the command line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Want {
    /// A bare ID: whichever the trash has with it.
    Any,
    Folder,
    File,
}

/// The IDs given (`123`, `folder:123` or `file:123`), each once, in order.
fn parse_targets(args: &[String]) -> Result<Vec<(Want, u64)>, O2Error> {
    let mut out = Vec::new();
    for arg in args {
        let (want, id) = match arg.split_once(':') {
            Some(("folder", id)) => (Want::Folder, id),
            Some(("file", id)) => (Want::File, id),
            Some(_) => {
                return Err(O2Error::Invalid(format!(
                    "'{}': give an ID from `o2cloud trash`, or folder:<id> / file:<id>",
                    arg
                )))
            }
            None => (Want::Any, arg.as_str()),
        };
        let id: u64 = id
            .trim()
            .parse()
            .ok()
            .filter(|&id| id != 0)
            .ok_or_else(|| {
                O2Error::Invalid(format!(
                    "'{}' isn't an ID: the trash is handled by IDs, as `o2cloud trash` lists them",
                    arg
                ))
            })?;
        if !out.contains(&(want, id)) {
            out.push((want, id));
        }
    }
    Ok(out)
}

/// The items of `listing` the targets name: all of them, or an error
/// saying which aren't there (nothing is done to the others then: a typo
/// shouldn't leave half a job done, least of all a deletion).
fn select(targets: &[(Want, u64)], listing: &TrashListing) -> Result<Vec<TrashItem>, O2Error> {
    if listing.truncated {
        return Err(O2Error::Api(
            "the trash couldn't be listed to its end, so nothing was done; try again".into(),
        ));
    }
    let mut chosen: Vec<TrashItem> = Vec::new();
    let mut missing = Vec::new();
    let mut ambiguous = Vec::new();
    for &(want, id) in targets {
        let matches: Vec<&TrashItem> = listing
            .items
            .iter()
            .filter(|i| i.id == id)
            .filter(|i| match want {
                Want::Any => true,
                Want::Folder => i.kind == TrashKind::Folder,
                Want::File => i.kind == TrashKind::File,
            })
            .collect();
        match matches.as_slice() {
            [] => missing.push(id),
            [item] if matches!(item.kind, TrashKind::Unknown(_)) => {
                return Err(O2Error::Invalid(format!(
                    "{}: the trash has it as something this version can't restore or delete",
                    id
                )))
            }
            [item] => {
                if !chosen
                    .iter()
                    .any(|c| c.kind == item.kind && c.id == item.id)
                {
                    chosen.push((*item).clone());
                }
            }
            _ => ambiguous.push(id),
        }
    }
    if !ambiguous.is_empty() {
        let list: Vec<String> = ambiguous.iter().map(u64::to_string).collect();
        return Err(O2Error::Ambiguous(format!(
            "{} is both a folder and a file in the trash: say folder:<id> or file:<id>",
            list.join(", ")
        )));
    }
    if !missing.is_empty() {
        let list: Vec<String> = missing.iter().map(u64::to_string).collect();
        return Err(O2Error::NotFound(format!(
            "not in the trash: {} (nothing was done). What is inside a trashed folder \
             isn't listed on its own: it comes back with the folder",
            list.join(", ")
        )));
    }
    Ok(chosen)
}

/// `folder`, `file` or `unknown`.
fn kind_name(item: &TrashItem) -> &'static str {
    match item.kind {
        TrashKind::Folder => "folder",
        TrashKind::File => "file",
        TrashKind::Unknown(_) => "unknown",
    }
}

/// When O2 Cloud deletes it by itself, if the account says how long the
/// trash keeps things.
fn expires_ms(item: &TrashItem, expiry_minutes: Option<u64>) -> Option<u64> {
    Some(item.deleted_ms? + expiry_minutes? * 60_000)
}

/// The name to show: a folder ends in `/`, and one with no name says so.
fn shown_name(item: &TrashItem) -> String {
    match (&item.kind, item.name.is_empty()) {
        (TrashKind::Folder, true) => "(no name)/".into(),
        (TrashKind::Folder, false) => format!("{}/", item.name),
        (_, true) => "(no name)".into(),
        _ => item.name.clone(),
    }
}

fn item_json(item: &TrashItem, expiry_minutes: Option<u64>) -> serde_json::Value {
    let expires = expires_ms(item, expiry_minutes);
    serde_json::json!({
        "id": item.id,
        "kind": kind_name(item),
        "name": item.name,
        "mediatype": item.mediatype,
        "size": item.size,
        "deleted": format_date_iso(item.deleted_ms),
        "deleted_ms": item.deleted_ms,
        "expires": format_date_iso(expires),
        "expires_ms": expires,
        "origin": item.origin,
    })
}

/// Folders first, then files; the latest moved there first.
fn sort_items(items: &mut [TrashItem]) {
    items.sort_by(|a, b| {
        (a.kind != TrashKind::Folder)
            .cmp(&(b.kind != TrashKind::Folder))
            .then(b.deleted_ms.cmp(&a.deleted_ms))
            .then(a.id.cmp(&b.id))
    });
}

fn count(items: &[TrashItem]) -> (usize, usize) {
    let folders = items.iter().filter(|i| i.kind == TrashKind::Folder).count();
    let files = items.iter().filter(|i| i.kind == TrashKind::File).count();
    (folders, files)
}

/// `o2cloud trash`: list what is in the trash.
pub async fn list_trash(client: &O2Client, auth: &AuthConfig, json: bool) -> Result<(), O2Error> {
    let (listing, space, limits) = tokio::join!(
        client.trash_items(auth),
        client.storage_space(auth),
        client.account_limits(auth)
    );
    let mut listing = listing?;
    let trash_size = space.ok().map(|s| s.softdeleted);
    let expiry = limits.ok().and_then(|l| l.trash_expiry_minutes);
    sort_items(&mut listing.items);
    let (folders, files) = count(&listing.items);
    if json {
        let items: Vec<serde_json::Value> =
            listing.items.iter().map(|i| item_json(i, expiry)).collect();
        print_json(&serde_json::json!({
            "items": items,
            "folders": folders,
            "files": files,
            "trash_size": trash_size,
            "trash_expiry_minutes": expiry,
            "truncated": listing.truncated,
        }));
        return Ok(());
    }
    if listing.items.is_empty() {
        println!("The trash is empty.");
        return Ok(());
    }
    println!(
        "{:<12}  {:>10}  {:<16}  {:<16}  NAME",
        "ID", "SIZE", "DELETED (UTC)", "EXPIRES (UTC)"
    );
    for item in &listing.items {
        let size = item.size.map(format_size).unwrap_or_else(|| "-".into());
        let expires = match expires_ms(item, expiry) {
            Some(ms) => format_date(Some(ms)),
            None => "-".into(),
        };
        let icon = if item.kind == TrashKind::Folder {
            "📁 "
        } else {
            ""
        };
        println!(
            "{:<12}  {:>10}  {:<16}  {:<16}  {}{}",
            item.id,
            size,
            format_date(item.deleted_ms),
            expires,
            icon,
            shown_name(item)
        );
    }
    println!();
    let total = match trash_size {
        Some(bytes) => format!(", {} in all", format_size(bytes)),
        None => String::new(),
    };
    println!("  {} folder(s), {} file(s){}", folders, files, total);
    println!(
        "  What is inside a trashed folder isn't listed: it comes back with the folder \
         (`o2cloud trash restore <id>`)."
    );
    if let Some(minutes) = expiry {
        println!(
            "  O2 Cloud deletes them for good {} days after they're moved here.",
            minutes / (60 * 24)
        );
    }
    if listing.truncated {
        crate::warn!("  ⚠ The trash couldn't be listed to its end: this is part of it");
    }
    Ok(())
}

/// What happened to each item a command was given.
#[derive(Default)]
struct Outcome {
    done: Vec<serde_json::Value>,
    failed: Vec<serde_json::Value>,
    /// The trash could be listed afterwards to check what happened.
    verified: bool,
}

fn entry(item: &TrashItem) -> serde_json::Value {
    serde_json::json!({ "id": item.id, "kind": kind_name(item), "name": item.name })
}

fn failed_entry(item: &TrashItem, why: &str) -> serde_json::Value {
    let mut e = entry(item);
    e["error"] = crate::redact::text(why).into();
    e
}

/// Whether `item` is still listed in `listing`.
fn still_there(item: &TrashItem, listing: &TrashListing) -> bool {
    listing
        .items
        .iter()
        .any(|i| i.kind == item.kind && i.id == item.id)
}

/// The error a command returns when some (or all) of its items failed.
fn outcome_error(outcome: &Outcome, what: &str) -> Option<O2Error> {
    if outcome.failed.is_empty() {
        return None;
    }
    let first = outcome.failed[0]["error"]
        .as_str()
        .unwrap_or("")
        .to_string();
    if outcome.done.is_empty() {
        Some(O2Error::Api(format!(
            "nothing could be {}: {}",
            what, first
        )))
    } else {
        Some(O2Error::Partial(format!(
            "{} of {} could not be {}",
            outcome.failed.len(),
            outcome.failed.len() + outcome.done.len(),
            what
        )))
    }
}

/// `o2cloud trash restore <id>...`: bring folders and files back where
/// they were.
pub async fn restore(
    client: &O2Client,
    auth: &AuthConfig,
    args: &[String],
    json: bool,
) -> Result<(), O2Error> {
    let targets = parse_targets(args)?;
    let listing = client.trash_items(auth).await?;
    let chosen = select(&targets, &listing)?;
    let (folders, files): (Vec<&TrashItem>, Vec<&TrashItem>) =
        chosen.iter().partition(|i| i.kind == TrashKind::Folder);

    // Folders one by one (the only way O2 Cloud takes them); a failure is
    // kept until the listing afterwards says whether it did happen.
    let mut errors: HashMap<(bool, u64), String> = HashMap::new();
    let mut new_names: HashMap<u64, String> = HashMap::new();
    for item in &folders {
        match client.restore_trashed_folder(item, auth).await {
            Ok(Some(name)) => {
                new_names.insert(item.id, name);
            }
            Ok(None) => {}
            Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
            Err(e) => {
                errors.insert((true, item.id), e.to_string());
            }
        }
    }
    for chunk in files.chunks(TRASH_CHUNK) {
        match client.restore_trashed_files(chunk, auth).await {
            Ok(()) => {}
            Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
            Err(e) => {
                for item in chunk {
                    errors.insert((false, item.id), e.to_string());
                }
            }
        }
    }

    // What the trash has now says what came back.
    let after = client.trash_items(auth).await;
    let mut outcome = Outcome {
        verified: after.as_ref().is_ok_and(|l| !l.truncated),
        ..Default::default()
    };
    let restored: Vec<&TrashItem> = chosen
        .iter()
        .filter(|item| {
            let key = (item.kind == TrashKind::Folder, item.id);
            match &after {
                Ok(l) if !l.truncated => !still_there(item, l),
                _ => !errors.contains_key(&key),
            }
        })
        .collect();
    for item in &chosen {
        if !restored
            .iter()
            .any(|r| r.kind == item.kind && r.id == item.id)
        {
            let key = (item.kind == TrashKind::Folder, item.id);
            let why = errors
                .get(&key)
                .cloned()
                .unwrap_or_else(|| "still in the trash".into());
            outcome.failed.push(failed_entry(item, &why));
        }
    }

    // Where each came back, and what O2 Cloud did with its name.
    let live_folders = client.get_all_folders_now(auth).await.unwrap_or_default();
    let folder_name: HashMap<u64, String> = live_folders
        .iter()
        .map(|f| (f.id, f.name.clone()))
        .collect();
    let file_ids: Vec<u64> = restored
        .iter()
        .filter(|i| i.kind == TrashKind::File)
        .map(|i| i.id)
        .collect();
    let media = if file_ids.is_empty() {
        Vec::new()
    } else {
        client
            .get_media_by_ids(&file_ids, auth)
            .await
            .unwrap_or_default()
    };
    let mut warnings = Vec::new();
    let mut siblings: HashMap<u64, Vec<crate::api::MediaItem>> = HashMap::new();
    for item in &restored {
        let mut e = entry(item);
        if item.kind == TrashKind::Folder {
            let now = new_names.get(&item.id).cloned().or_else(|| {
                live_folders
                    .iter()
                    .find(|f| f.id == item.id)
                    .map(|f| f.name.clone())
            });
            if let Some(now) = &now {
                e["name"] = now.clone().into();
                if *now != item.name {
                    warnings.push(format!(
                        "{}/: came back as {}/, as a folder of that name is there again",
                        item.name, now
                    ));
                }
            }
            if folder_name.contains_key(&item.id) {
                e["path"] = resolve_path(item.id, &folder_name, &live_folders).into();
            }
            e["folder_id"] = item.id.into();
        } else if let Some(m) = media.iter().find(|m| m.id == item.id) {
            let parent = m.folderid;
            e["folder_id"] = parent.into();
            match parent {
                Some(fid) if folder_name.contains_key(&fid) => {
                    let dir = resolve_path(fid, &folder_name, &live_folders);
                    let path = if dir == "/" {
                        format!("/{}", item.name)
                    } else {
                        format!("{}/{}", dir, item.name)
                    };
                    e["path"] = path.clone().into();
                    if let std::collections::hash_map::Entry::Vacant(slot) = siblings.entry(fid) {
                        slot.insert(client.get_folder_media(fid, auth).await.unwrap_or_default());
                    }
                    let twins = siblings[&fid]
                        .iter()
                        .filter(|s| s.id != item.id && s.name.as_deref() == Some(&item.name))
                        .count();
                    if twins > 0 {
                        warnings.push(format!(
                            "{}: back next to another file of that name; \
                             `o2cloud ls` shows both with their IDs",
                            path
                        ));
                    }
                }
                Some(fid) => warnings.push(format!(
                    "{}: restored, but its folder (ID {}) is in the trash or inside a trashed \
                     folder, so it isn't seen: restore that folder too",
                    item.name, fid
                )),
                None => {}
            }
        }
        outcome.done.push(e);
    }

    if !outcome.verified {
        warnings
            .push("the trash couldn't be listed afterwards to check what came back".to_string());
    }
    if json {
        print_json(&serde_json::json!({
            "restored": outcome.done,
            "failed": outcome.failed,
            "verified": outcome.verified,
            "warnings": warnings,
        }));
    } else {
        for e in &outcome.done {
            let shown = e["path"].as_str().or(e["name"].as_str()).unwrap_or("");
            println!("✓ Restored {} ({})", shown, e["id"]);
        }
        for e in &outcome.failed {
            crate::warn!(
                "  ⚠ {} ({}): {}",
                e["name"].as_str().unwrap_or(""),
                e["id"],
                e["error"].as_str().unwrap_or("")
            );
        }
        for w in &warnings {
            crate::warn!("  ⚠ {}", w);
        }
    }
    match outcome_error(&outcome, "restored") {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Ask whether to go on (`what` says what will happen). Without a terminal
/// to ask at, only `--yes` goes on.
fn confirm(what: &str, yes: bool) -> Result<bool, O2Error> {
    if yes {
        return Ok(true);
    }
    if !can_ask() {
        return Err(O2Error::Invalid(format!(
            "refusing to {} without a terminal to ask at; re-run with --yes (-y) to confirm",
            what
        )));
    }
    eprint!("⚠ This will {}. It can't be undone. Continue? [y/N] ", what);
    let mut input = String::new();
    std::io::stdin()
        .read_line(&mut input)
        .map_err(O2Error::Io)?;
    Ok(input.trim().eq_ignore_ascii_case("y"))
}

/// "2 folder(s) and 3 file(s) (1.2 MB)".
fn describe(items: &[TrashItem]) -> String {
    let (folders, files) = count(items);
    let bytes: u64 = items.iter().filter_map(|i| i.size).sum();
    let mut s = format!("{} folder(s) and {} file(s)", folders, files);
    if bytes > 0 {
        s.push_str(&format!(" ({} in the files)", format_size(bytes)));
    }
    s
}

fn print_aborted(json: bool, key: &str) {
    if json {
        print_json(&serde_json::json!({ key: [], "aborted": true }));
    } else {
        eprintln!("Aborted.");
    }
}

/// Of `items` (read from the trash), those O2 Cloud has in use: folders
/// in the folder list, files it returns as files. Deleting them "for good"
/// would delete live things, so any is a reason to stop.
async fn in_use(
    client: &O2Client,
    auth: &AuthConfig,
    items: &[TrashItem],
) -> Result<Vec<u64>, O2Error> {
    let mut live = Vec::new();
    if items.iter().any(|i| i.kind == TrashKind::Folder) {
        let folders: HashSet<u64> = client
            .get_all_folders_now(auth)
            .await?
            .iter()
            .map(|f| f.id)
            .collect();
        live.extend(
            items
                .iter()
                .filter(|i| i.kind == TrashKind::Folder && folders.contains(&i.id))
                .map(|i| i.id),
        );
    }
    let file_ids: Vec<u64> = items
        .iter()
        .filter(|i| i.kind == TrashKind::File)
        .map(|i| i.id)
        .collect();
    for chunk in file_ids.chunks(TRASH_CHUNK) {
        // A file in the trash isn't returned; one that is, is in use.
        live.extend(
            client
                .get_media_by_ids(chunk, auth)
                .await?
                .iter()
                .map(|m| m.id),
        );
    }
    Ok(live)
}

/// `o2cloud trash rm <id>...`: delete for good folders and files in the
/// trash.
pub async fn purge(
    client: &O2Client,
    auth: &AuthConfig,
    args: &[String],
    yes: bool,
    json: bool,
) -> Result<(), O2Error> {
    let targets = parse_targets(args)?;
    let chosen = select(&targets, &client.trash_items(auth).await?)?;
    if !confirm(&format!("delete for good {}", describe(&chosen)), yes)? {
        print_aborted(json, "deleted");
        return Ok(());
    }
    // The question may have waited a while: list again, and send only what
    // is still in the trash and not in use.
    let chosen = select(&targets, &client.trash_items(auth).await?)?;
    let live = in_use(client, auth, &chosen).await?;
    if !live.is_empty() {
        let list: Vec<String> = live.iter().map(u64::to_string).collect();
        return Err(O2Error::Invalid(format!(
            "{} is in use, not only in the trash (it was just restored?): nothing was deleted",
            list.join(", ")
        )));
    }
    for item in &chosen {
        crate::log::info(
            "trash",
            "delete for good",
            serde_json::json!({ "id": item.id, "kind": kind_name(item), "name": item.name }),
        );
    }

    let (folders, files): (Vec<&TrashItem>, Vec<&TrashItem>) =
        chosen.iter().partition(|i| i.kind == TrashKind::Folder);
    let mut errors: HashMap<(bool, u64), String> = HashMap::new();
    for (is_folder, group) in [(false, &files), (true, &folders)] {
        for chunk in group.chunks(TRASH_CHUNK) {
            match client.purge_trashed(chunk, auth).await {
                Ok(()) => {}
                Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
                Err(e) => {
                    for item in chunk {
                        errors.insert((is_folder, item.id), e.to_string());
                    }
                }
            }
        }
    }

    let after = client.trash_items(auth).await;
    let mut outcome = Outcome {
        verified: after.as_ref().is_ok_and(|l| !l.truncated),
        ..Default::default()
    };
    for item in &chosen {
        let key = (item.kind == TrashKind::Folder, item.id);
        let gone = match &after {
            Ok(l) if !l.truncated => !still_there(item, l),
            _ => !errors.contains_key(&key),
        };
        if gone {
            outcome.done.push(entry(item));
        } else {
            let why = errors
                .get(&key)
                .cloned()
                .unwrap_or_else(|| "still in the trash".into());
            outcome.failed.push(failed_entry(item, &why));
        }
    }
    if json {
        print_json(&serde_json::json!({
            "deleted": outcome.done,
            "failed": outcome.failed,
            "verified": outcome.verified,
            "aborted": false,
        }));
    } else {
        for e in &outcome.done {
            println!(
                "✓ Deleted for good {} ({})",
                e["name"].as_str().unwrap_or(""),
                e["id"]
            );
        }
        for e in &outcome.failed {
            crate::warn!(
                "  ⚠ {} ({}): {}",
                e["name"].as_str().unwrap_or(""),
                e["id"],
                e["error"].as_str().unwrap_or("")
            );
        }
        if !outcome.verified {
            crate::warn!("  ⚠ The trash couldn't be listed afterwards to check it");
        }
    }
    match outcome_error(&outcome, "deleted for good") {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// `o2cloud trash empty`: delete for good everything in the trash.
pub async fn empty(
    client: &O2Client,
    auth: &AuthConfig,
    yes: bool,
    json: bool,
) -> Result<(), O2Error> {
    let (listing, space) = tokio::join!(client.trash_items(auth), client.storage_space(auth));
    let listing = listing?;
    let before = space.ok().map(|s| s.softdeleted);
    let (folders, files) = count(&listing.items);
    if listing.items.is_empty() && !listing.truncated {
        if json {
            print_json(&serde_json::json!({
                "emptied": false, "folders": 0, "files": 0, "freed": 0,
                "trash_size": before, "verified": true, "aborted": false,
            }));
        } else {
            println!("The trash is empty.");
        }
        return Ok(());
    }
    let what = match before {
        Some(bytes) => format!(
            "empty the trash: {} folder(s) and {} file(s), {} in all",
            folders,
            files,
            format_size(bytes)
        ),
        None => format!(
            "empty the trash: {} folder(s) and {} file(s)",
            folders, files
        ),
    };
    if !confirm(&what, yes)? {
        if json {
            print_json(&serde_json::json!({ "emptied": false, "aborted": true }));
        } else {
            eprintln!("Aborted.");
        }
        return Ok(());
    }
    crate::log::info(
        "trash",
        "empty",
        serde_json::json!({ "folders": folders, "files": files, "trash_size": before }),
    );
    client.empty_trash(auth).await?;

    let (after, space) = tokio::join!(client.trash_items(auth), client.storage_space(auth));
    let left = after.as_ref().ok().map(|l| l.items.len());
    let after_size = space.ok().map(|s| s.softdeleted);
    let freed = match (before, after_size) {
        (Some(b), Some(a)) => Some(b.saturating_sub(a)),
        _ => None,
    };
    let verified = after.as_ref().is_ok_and(|l| !l.truncated);
    if json {
        print_json(&serde_json::json!({
            "emptied": true,
            // What the trash listed before: anything moved there meanwhile
            // went too.
            "folders": folders,
            "files": files,
            "freed": freed,
            "trash_size": after_size,
            "left": left,
            "verified": verified,
            "aborted": false,
        }));
    } else {
        match freed {
            Some(bytes) => println!("✓ Emptied the trash: {} freed", format_size(bytes)),
            None => println!("✓ Emptied the trash"),
        }
        match left {
            Some(n) if n > 0 => crate::warn!(
                "  ⚠ {} item(s) are in the trash again (moved there meanwhile?)",
                n
            ),
            Some(_) => {}
            None => crate::warn!("  ⚠ The trash couldn't be listed afterwards to check it"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u64, kind: TrashKind) -> TrashItem {
        TrashItem {
            id,
            name: format!("n{id}"),
            mediatype: (kind == TrashKind::File).then(|| "file".to_string()),
            size: (kind == TrashKind::File).then_some(10),
            deleted_ms: Some(1_000),
            origin: None,
            kind,
        }
    }

    fn listing(items: Vec<TrashItem>) -> TrashListing {
        TrashListing {
            items,
            truncated: false,
        }
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_parse_targets() {
        assert_eq!(
            parse_targets(&args(&["5", "folder:6", "file:7", "5", " 8"])).unwrap(),
            vec![
                (Want::Any, 5),
                (Want::Folder, 6),
                (Want::File, 7),
                (Want::Any, 8)
            ]
        );
        for bad in ["0", "folder:0", "abc", "dir:5", "-3", "", "file:", "/a/b"] {
            assert!(parse_targets(&args(&[bad])).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_select() {
        let l = listing(vec![
            item(1, TrashKind::Folder),
            item(2, TrashKind::File),
            item(3, TrashKind::Folder),
            item(3, TrashKind::File),
            item(4, TrashKind::Unknown("x".into())),
        ]);
        let ids = |v: Vec<TrashItem>| v.iter().map(|i| (i.id, i.kind.clone())).collect::<Vec<_>>();
        assert_eq!(
            ids(select(&[(Want::Any, 1), (Want::Any, 2)], &l).unwrap()),
            vec![(1, TrashKind::Folder), (2, TrashKind::File)]
        );
        // A kind picks one of two with the same ID; without, it's ambiguous.
        assert_eq!(
            ids(select(&[(Want::File, 3)], &l).unwrap()),
            vec![(3, TrashKind::File)]
        );
        assert!(matches!(
            select(&[(Want::Any, 3)], &l),
            Err(O2Error::Ambiguous(_))
        ));
        // The wrong kind isn't there.
        assert!(matches!(
            select(&[(Want::File, 1)], &l),
            Err(O2Error::NotFound(_))
        ));
        // One missing: none is chosen, and the message names it.
        match select(&[(Want::Any, 1), (Want::Any, 99)], &l) {
            Err(O2Error::NotFound(m)) => assert!(m.contains("99") && !m.contains(" 1,")),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            select(&[(Want::Any, 4)], &l),
            Err(O2Error::Invalid(_))
        ));
        // Named twice (bare and with its kind): chosen once.
        assert_eq!(
            select(&[(Want::Any, 2), (Want::File, 2)], &l)
                .unwrap()
                .len(),
            1
        );
        // A listing cut short chooses nothing.
        let mut cut = listing(vec![item(1, TrashKind::Folder)]);
        cut.truncated = true;
        assert!(select(&[(Want::Any, 1)], &cut).is_err());
    }

    #[test]
    fn test_expires_and_sort() {
        let mut a = item(1, TrashKind::File);
        a.deleted_ms = Some(1_000);
        assert_eq!(expires_ms(&a, Some(2)), Some(121_000));
        assert_eq!(expires_ms(&a, None), None);
        a.deleted_ms = None;
        assert_eq!(expires_ms(&a, Some(2)), None);

        let mut items = vec![
            TrashItem {
                deleted_ms: Some(5),
                ..item(1, TrashKind::File)
            },
            TrashItem {
                deleted_ms: Some(1),
                ..item(2, TrashKind::Folder)
            },
            TrashItem {
                deleted_ms: Some(9),
                ..item(3, TrashKind::File)
            },
            TrashItem {
                deleted_ms: Some(7),
                ..item(4, TrashKind::Folder)
            },
        ];
        sort_items(&mut items);
        assert_eq!(
            items.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![4, 2, 3, 1]
        );
    }

    #[test]
    fn test_still_there_and_outcome() {
        let l = listing(vec![item(1, TrashKind::Folder), item(2, TrashKind::File)]);
        assert!(still_there(&item(1, TrashKind::Folder), &l));
        // The same ID as the other kind isn't it.
        assert!(!still_there(&item(1, TrashKind::File), &l));
        assert!(!still_there(&item(3, TrashKind::File), &l));

        let mut o = Outcome::default();
        assert!(outcome_error(&o, "x").is_none());
        o.failed
            .push(failed_entry(&item(1, TrashKind::File), "boom"));
        assert!(matches!(outcome_error(&o, "x"), Some(O2Error::Api(_))));
        o.done.push(entry(&item(2, TrashKind::File)));
        assert!(matches!(outcome_error(&o, "x"), Some(O2Error::Partial(_))));
    }

    #[test]
    fn test_shown_name_and_describe() {
        assert_eq!(shown_name(&item(1, TrashKind::Folder)), "n1/");
        let mut nameless = item(1, TrashKind::Folder);
        nameless.name.clear();
        assert_eq!(shown_name(&nameless), "(no name)/");
        assert_eq!(shown_name(&item(2, TrashKind::File)), "n2");
        assert_eq!(
            describe(&[item(1, TrashKind::Folder), item(2, TrashKind::File)]),
            "1 folder(s) and 1 file(s) (10 B in the files)"
        );
        assert_eq!(
            describe(&[item(1, TrashKind::Folder)]),
            "1 folder(s) and 0 file(s)"
        );
    }

    #[test]
    fn test_confirm_without_terminal() {
        assert!(confirm("x", true).unwrap());
        // Tests run without a terminal on stdin and stderr.
        if !can_ask() {
            assert!(matches!(confirm("x", false), Err(O2Error::Invalid(_))));
        }
    }
}
