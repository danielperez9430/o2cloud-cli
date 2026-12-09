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

use super::{can_ask, format_date, format_date_iso, resolve_path};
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
        return Err(O2Error::api(
            "the trash couldn't be listed to its end, so nothing was done; try again",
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
    item.deleted_ms?
        .checked_add(expiry_minutes?.checked_mul(60_000)?)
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
        "kind": kind_name(item),
        "ids": [item.id],
        "name": item.name,
        "type": item.mediatype,
        "size": item.size,
        "deleted": format_date_iso(item.deleted_ms),
        "expires": format_date_iso(expires),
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
        for i in &listing.items {
            crate::output::item(&item_json(i, expiry));
        }
        crate::output::summary(serde_json::json!({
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
            "  {} deletes them for good {} days after they're moved here.",
            crate::service::current().name(),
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
    /// The first request that failed, kept as it was (its kind says whether
    /// trying again may work).
    first_error: Option<O2Error>,
}

fn entry(item: &TrashItem) -> serde_json::Value {
    serde_json::json!({ "kind": kind_name(item), "ids": [item.id], "name": item.name })
}

/// A failed item: `why`, with the error of the request that failed
/// (`cause`: its code, status, SAPI code) when that is what `why` says.
fn failed_entry(
    item: &TrashItem,
    why: &str,
    cause: Option<&serde_json::Value>,
) -> serde_json::Value {
    let mut e = entry(item);
    e["action"] = "failed".into();
    e["error"] = match cause {
        Some(cause) if cause["message"] == why => cause.clone(),
        _ => serde_json::json!({
            "code": "api_error", "message": why, "retryable": false,
            "status": null, "sapi_code": null,
        }),
    };
    e
}

/// What an entry's error says.
fn error_text(e: &serde_json::Value) -> &str {
    e["error"]["message"].as_str().unwrap_or("")
}

/// The outcome's items, `done` with `action`, then those that failed.
fn outcome_items(outcome: &Outcome, action: &str) -> Vec<serde_json::Value> {
    let done = outcome.done.iter().map(|e| {
        let mut e = e.clone();
        e["action"] = action.into();
        e
    });
    done.chain(outcome.failed.iter().cloned()).collect()
}

fn emit_outcome(outcome: &Outcome, action: &str) {
    for e in outcome_items(outcome, action) {
        crate::output::item(&e);
    }
}

/// Whether `item` is still listed in `listing`.
fn still_there(item: &TrashItem, listing: &TrashListing) -> bool {
    listing
        .items
        .iter()
        .any(|i| i.kind == item.kind && i.id == item.id)
}

/// Whether a request sent for an item did what it should. `listed`: whether
/// the trash still lists it afterwards (`None`: it couldn't be listed);
/// `error`: what the request answered; `confirmed`: whether the account
/// shows the result (a restored item in use again, a deleted one not in
/// use), `None` if that couldn't be checked. Gone from the trash isn't
/// enough when it can be checked: something else may have restored or
/// deleted it meanwhile. `unconfirmed` says what happened then.
fn fate(
    listed: Option<bool>,
    error: Option<&str>,
    confirmed: Option<bool>,
    unconfirmed: &str,
) -> Result<(), String> {
    match (listed, confirmed, error) {
        (Some(true), _, e) => Err(e.unwrap_or("still in the trash").to_string()),
        (Some(false), Some(true), _) => Ok(()),
        (Some(false), Some(false), _) => Err(unconfirmed.to_string()),
        (_, _, None) => Ok(()),
        (_, _, Some(e)) => Err(e.to_string()),
    }
}

/// The error a command returns when some (or all) of its items failed.
fn outcome_error(outcome: &mut Outcome, what: &str) -> Option<O2Error> {
    if outcome.failed.is_empty() {
        return None;
    }
    if outcome.done.is_empty() {
        if let Some(e) = outcome.first_error.take() {
            return Some(e);
        }
        let first = error_text(&outcome.failed[0]).to_string();
        return Some(O2Error::api(format!(
            "nothing could be {}: {}",
            what, first
        )));
    }
    Some(O2Error::Partial(format!(
        "{} of {} could not be {}",
        outcome.failed.len(),
        outcome.failed.len() + outcome.done.len(),
        what
    )))
}

/// The files of `ids` O2 Cloud has in use, a chunk at a time (a file in
/// the trash isn't returned).
async fn live_files(
    client: &O2Client,
    auth: &AuthConfig,
    ids: &[u64],
) -> Result<Vec<crate::api::MediaItem>, O2Error> {
    let mut found = Vec::new();
    for chunk in ids.chunks(TRASH_CHUNK) {
        found.extend(client.get_media_by_ids(chunk, auth).await?);
    }
    Ok(found)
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

    let mut outcome = Outcome::default();
    // A failure is kept until the listing afterwards says whether it did
    // happen after all.
    let mut errors: HashMap<(bool, u64), serde_json::Value> = HashMap::new();
    let mut new_names: HashMap<u64, String> = HashMap::new();
    let mut note = |outcome: &mut Outcome, key, e: O2Error| {
        errors.insert(key, e.item_json());
        outcome.first_error.get_or_insert(e);
    };

    // Folders one by one (the only way O2 Cloud takes them). One inside
    // another trashed folder can't be restored on its own (FOL-1004): if
    // that folder came back meanwhile, it's tried again.
    let mut pending: Vec<&TrashItem> = folders.clone();
    for round in 0..2 {
        let mut retry = Vec::new();
        let mut any_back = false;
        for item in pending {
            match client.restore_trashed_folder(item, auth).await {
                Ok(name) => {
                    any_back = true;
                    if let Some(name) = name {
                        new_names.insert(item.id, name);
                    }
                }
                Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
                Err(e) if round == 0 && e.sapi_code() == Some("FOL-1004") => retry.push((item, e)),
                Err(e) => note(&mut outcome, (true, item.id), e),
            }
        }
        if retry.is_empty() {
            break;
        }
        if !any_back || round == 1 {
            for (item, e) in retry {
                note(&mut outcome, (true, item.id), e);
            }
            break;
        }
        pending = retry.into_iter().map(|(item, _)| item).collect();
    }

    // Files in requests of a chunk each (O2 Cloud restores none of a
    // request if one fails), leaving out those it couldn't take.
    let (files, odd): (Vec<&TrashItem>, Vec<&TrashItem>) = files
        .into_iter()
        .partition(|i| crate::api::restorable_file(i));
    for item in odd {
        note(
            &mut outcome,
            (false, item.id),
            O2Error::Invalid(format!(
                "the trash says it's a '{}', which this version can't restore",
                item.mediatype.as_deref().unwrap_or("?")
            )),
        );
    }
    for chunk in files.chunks(TRASH_CHUNK) {
        match client.restore_trashed_files(chunk, auth).await {
            Ok(()) => {}
            Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
            Err(e) => {
                for item in chunk {
                    errors.insert((false, item.id), e.item_json());
                }
                outcome.first_error.get_or_insert(e);
            }
        }
    }

    // What the trash and the account have now say what came back.
    let after = client.trash_items(auth).await;
    outcome.verified = after.as_ref().is_ok_and(|l| !l.truncated);
    let live_folders = client.get_all_folders_now(auth).await;
    let gone_files: Vec<u64> = chosen
        .iter()
        .filter(|i| i.kind == TrashKind::File)
        .map(|i| i.id)
        .collect();
    let media = live_files(client, auth, &gone_files).await;
    let mut warnings = Vec::new();
    if live_folders.is_err() || media.is_err() {
        warnings.push(
            "where some came back couldn't be looked up; `o2cloud find` shows it".to_string(),
        );
    }
    let empty_folders = Vec::new();
    let all_folders = live_folders.as_ref().unwrap_or(&empty_folders);
    let folder_name: HashMap<u64, String> =
        all_folders.iter().map(|f| (f.id, f.name.clone())).collect();
    let path_in = |dir: u64, name: &str| {
        let dir = resolve_path(dir, &folder_name, all_folders);
        if dir == "/" {
            format!("/{}", name)
        } else {
            format!("{}/{}", dir, name)
        }
    };

    let mut siblings: HashMap<u64, Vec<crate::api::MediaItem>> = HashMap::new();
    for item in &chosen {
        let key = (item.kind == TrashKind::Folder, item.id);
        let listed = match &after {
            Ok(l) if !l.truncated => Some(still_there(item, l)),
            _ => None,
        };
        let back_folder = all_folders.iter().find(|f| f.id == item.id);
        let back_file = media
            .as_ref()
            .ok()
            .and_then(|m| m.iter().find(|m| m.id == item.id));
        let confirmed = match item.kind {
            TrashKind::Folder => live_folders.as_ref().ok().map(|_| back_folder.is_some()),
            _ => media.as_ref().ok().map(|_| back_file.is_some()),
        };
        if let Err(why) = fate(
            listed,
            errors.get(&key).and_then(|e| e["message"].as_str()),
            confirmed,
            "it's no longer in the trash, but it isn't back either (deleted for good meanwhile?)",
        ) {
            outcome
                .failed
                .push(failed_entry(item, &why, errors.get(&key)));
            continue;
        }

        let mut e = entry(item);
        if let Some(folder) = back_folder {
            let now = new_names
                .get(&item.id)
                .cloned()
                .unwrap_or_else(|| folder.name.clone());
            if now != item.name {
                warnings.push(format!(
                    "{}/: came back as {}/, as a folder of that name is there again",
                    item.name, now
                ));
            }
            e["path"] = path_in(folder.parentid, &now).into();
            e["name"] = now.into();
            e["folderid"] = folder.parentid.into();
        } else if let Some(m) = back_file {
            match m.folderid {
                Some(fid) if folder_name.contains_key(&fid) => {
                    let path = path_in(fid, &item.name);
                    e["folderid"] = fid.into();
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
                // Back in a folder that is still in the trash: nothing would
                // show it, and deleting that folder for good would take it.
                // It goes back to the trash.
                Some(fid) if live_folders.is_ok() => {
                    let why = format!(
                        "its folder (ID {}) is in the trash, where it would be hidden, so it was \
                         put back in the trash: restore that folder instead",
                        fid
                    );
                    match client.delete_files(&[item.id], auth).await {
                        Ok(()) => {
                            outcome.failed.push(failed_entry(item, &why, None));
                            continue;
                        }
                        Err(_) => warnings.push(format!(
                            "{}: restored into its folder (ID {}), which is in the trash, so it \
                             isn't seen: restore that folder too",
                            item.name, fid
                        )),
                    }
                    e["folderid"] = fid.into();
                }
                other => e["folderid"] = other.into(),
            }
        }
        outcome.done.push(e);
    }

    if !outcome.verified {
        warnings
            .push("the trash couldn't be listed afterwards to check what came back".to_string());
    }
    if json {
        emit_outcome(&outcome, "restored");
        crate::output::summary(serde_json::json!({
            "restored": outcome.done.len(),
            "failed": outcome.failed.len(),
            "verified": outcome.verified,
            "warnings": warnings,
        }));
    } else {
        for e in &outcome.done {
            let shown = e["path"].as_str().or(e["name"].as_str()).unwrap_or("");
            println!("✓ Restored {} ({})", shown, e["ids"][0]);
        }
        for e in &outcome.failed {
            crate::warn!(
                "  ⚠ {} ({}): {}",
                e["name"].as_str().unwrap_or(""),
                e["ids"][0],
                error_text(e)
            );
        }
        for w in &warnings {
            crate::warn!("  ⚠ {}", w);
        }
    }
    match outcome_error(&mut outcome, "restored") {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Ask whether to go on (`what` says what will happen). Without a terminal
/// to ask at, only `--yes` goes on.
pub(crate) fn confirm(what: &str, yes: bool) -> Result<bool, O2Error> {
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

/// "2 folder(s), with everything in them, and 3 file(s) (1.2 MB in the
/// files)".
fn describe(items: &[TrashItem]) -> String {
    let (folders, files) = count(items);
    let bytes: u64 = items.iter().filter_map(|i| i.size).sum();
    let inside = if folders > 0 {
        ", with everything in them,"
    } else {
        ""
    };
    let mut s = format!("{} folder(s){} and {} file(s)", folders, inside, files);
    if bytes > 0 {
        s.push_str(&format!(" ({} in the files)", format_size(bytes)));
    }
    s
}

/// Of `items` (read from the trash), those O2 Cloud has in use: folders
/// in the folder list, files it returns as files. Deleting them "for good"
/// would delete live things.
async fn in_use(
    client: &O2Client,
    auth: &AuthConfig,
    items: &[&TrashItem],
) -> Result<HashSet<(bool, u64)>, O2Error> {
    let mut live = HashSet::new();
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
                .map(|i| (true, i.id)),
        );
    }
    let file_ids: Vec<u64> = items
        .iter()
        .filter(|i| i.kind == TrashKind::File)
        .map(|i| i.id)
        .collect();
    live.extend(
        live_files(client, auth, &file_ids)
            .await?
            .iter()
            .map(|m| (false, m.id)),
    );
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
        return Err(O2Error::Cancelled);
    }
    // The question may have waited a while: list again, and send only what
    // is still in the trash and not in use.
    let chosen = select(&targets, &client.trash_items(auth).await?)?;
    let refs: Vec<&TrashItem> = chosen.iter().collect();
    let live = in_use(client, auth, &refs).await?;
    if !live.is_empty() {
        let list: Vec<String> = live.iter().map(|(_, id)| id.to_string()).collect();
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
    let mut outcome = Outcome::default();
    let mut errors: HashMap<(bool, u64), serde_json::Value> = HashMap::new();
    for (is_folder, group) in [(false, &files), (true, &folders)] {
        for chunk in group.chunks(TRASH_CHUNK) {
            match client.purge_trashed(chunk, auth).await {
                Ok(()) => {}
                Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
                Err(e) => {
                    for item in chunk {
                        errors.insert((is_folder, item.id), e.item_json());
                    }
                    outcome.first_error.get_or_insert(e);
                }
            }
        }
    }

    // Gone from the trash is deleted, unless it is in use again (restored
    // meanwhile by something else).
    let after = client.trash_items(auth).await;
    outcome.verified = after.as_ref().is_ok_and(|l| !l.truncated);
    let live_now = in_use(client, auth, &refs).await;
    for item in &chosen {
        let key = (item.kind == TrashKind::Folder, item.id);
        let listed = match &after {
            Ok(l) if !l.truncated => Some(still_there(item, l)),
            _ => None,
        };
        let confirmed = live_now.as_ref().ok().map(|l| !l.contains(&key));
        match fate(
            listed,
            errors.get(&key).and_then(|e| e["message"].as_str()),
            confirmed,
            "it was restored meanwhile, so it wasn't deleted",
        ) {
            Ok(()) => outcome.done.push(entry(item)),
            Err(why) => outcome
                .failed
                .push(failed_entry(item, &why, errors.get(&key))),
        }
    }
    if json {
        emit_outcome(&outcome, "purged");
        crate::output::summary(serde_json::json!({
            "purged": outcome.done.len(),
            "failed": outcome.failed.len(),
            "verified": outcome.verified,
        }));
    } else {
        for e in &outcome.done {
            println!(
                "✓ Deleted for good {} ({})",
                e["name"].as_str().unwrap_or(""),
                e["ids"][0]
            );
        }
        for e in &outcome.failed {
            crate::warn!(
                "  ⚠ {} ({}): {}",
                e["name"].as_str().unwrap_or(""),
                e["ids"][0],
                error_text(e)
            );
        }
        if !outcome.verified {
            crate::warn!("  ⚠ The trash couldn't be listed afterwards to check it");
        }
    }
    match outcome_error(&mut outcome, "deleted for good") {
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
            crate::output::summary(serde_json::json!({
                "emptied": false, "folders": 0, "files": 0, "freed": 0,
                "trash_size": before, "left": 0, "purged": 0, "failed": 0, "verified": true,
            }));
        } else {
            println!("The trash is empty.");
        }
        return Ok(());
    }
    let what = match before {
        Some(bytes) => format!(
            "empty the trash: {} folder(s), with everything in them, and {} file(s), {} in all",
            folders,
            files,
            format_size(bytes)
        ),
        None => format!(
            "empty the trash: {} folder(s), with everything in them, and {} file(s)",
            folders, files
        ),
    };
    if !confirm(&what, yes)? {
        return Err(O2Error::Cancelled);
    }
    crate::log::info(
        "trash",
        "empty",
        serde_json::json!({ "folders": folders, "files": files, "trash_size": before }),
    );
    // A failed request (a timeout while the server goes on, a gateway's
    // error) may still have emptied it: what is left says, as after any
    // empty; only if that can't be seen either is the run its error.
    let empty_failed = match client.empty_trash(auth).await {
        Ok(()) => None,
        Err(e @ (O2Error::SessionExpired | O2Error::NotLoggedIn | O2Error::Auth(_))) => {
            return Err(e)
        }
        Err(e) => {
            crate::info!("  (the empty request failed: {}; checking what is left)", e);
            Some(e)
        }
    };

    // O2 Cloud's empty can leave some of what was there (seen: big parts,
    // after a large empty): those go one by one, as `trash rm` would.
    // Anything moved there meanwhile is left.
    let mut after = client.trash_items(auth).await;
    if after.is_err() {
        if let Some(e) = empty_failed {
            return Err(e);
        }
    }
    let first_left = match &after {
        Ok(l) => left_from_before(&listing, l),
        Err(_) => Vec::new(),
    };
    let mut reasons: HashMap<(bool, u64), String> = HashMap::new();
    if !first_left.is_empty() {
        crate::log::info(
            "trash",
            "left after empty",
            serde_json::json!({ "items": first_left.len() }),
        );
        reasons = purge_left(client, auth, &listing, &first_left).await?;
        after = client.trash_items(auth).await;
    }

    let space = client.storage_space(auth).await;
    let after_size = space.ok().map(|s| s.softdeleted);
    let freed = match (before, after_size) {
        (Some(b), Some(a)) => Some(b.saturating_sub(a)),
        _ => None,
    };
    let verified = after.as_ref().is_ok_and(|l| !l.truncated);
    // Of what was there before, what is still there (when the trash could
    // be listed); otherwise what the deletion said it couldn't do.
    let not_deleted: Vec<serde_json::Value> = match &after {
        Ok(l) => left_from_before(&listing, l)
            .iter()
            .map(|i| {
                let left = format!(
                    "{}'s empty left it, and deleting it on its own didn't remove it",
                    crate::service::name()
                );
                let why = reasons
                    .get(&(i.kind == TrashKind::Folder, i.id))
                    .map(String::as_str)
                    .unwrap_or(&left);
                failed_entry(i, why, None)
            })
            .collect(),
        Err(_) => first_left
            .iter()
            .filter_map(|i| {
                reasons
                    .get(&(i.kind == TrashKind::Folder, i.id))
                    .map(|why| failed_entry(i, why, None))
            })
            .collect(),
    };
    let purged = match &after {
        Ok(_) => Some(first_left.len().saturating_sub(not_deleted.len())),
        Err(_) => None,
    };
    let left = after.as_ref().ok().map(|l| l.items.len());
    let new_since = left.map(|n| n.saturating_sub(not_deleted.len()));
    if json {
        for e in &not_deleted {
            crate::output::item(e);
        }
        crate::output::summary(serde_json::json!({
            "emptied": true,
            // What the trash listed before: anything moved there meanwhile
            // went too.
            "folders": folders,
            "files": files,
            "freed": freed,
            "trash_size": after_size,
            "left": left,
            // Of what was there, what O2 Cloud's empty left and was then
            // deleted one by one, and what is still there.
            "purged": purged,
            "failed": not_deleted.len(),
            "verified": verified,
        }));
    } else {
        match freed {
            Some(bytes) => println!("✓ Emptied the trash: {} freed", format_size(bytes)),
            None => println!("✓ Emptied the trash"),
        }
        if let Some(n) = purged.filter(|&n| n > 0) {
            crate::warn!(
                "  ⚠ {cloud}'s empty left {} item(s); they were deleted for good one by one",
                n,
                cloud = crate::service::name()
            );
        }
        for e in &not_deleted {
            crate::warn!(
                "  ⚠ still in the trash: {} ({}): {}",
                e["name"].as_str().unwrap_or(""),
                e["ids"][0],
                error_text(e)
            );
        }
        if let Some(n) = new_since.filter(|&n| n > 0) {
            crate::warn!(
                "  ⚠ {} item(s) were moved to the trash meanwhile; they're still there",
                n
            );
        }
        if !verified {
            crate::warn!("  ⚠ The trash couldn't be listed afterwards to check it");
        }
    }
    if not_deleted.is_empty() {
        Ok(())
    } else {
        Err(O2Error::Partial(format!(
            "{} item(s) are still in the trash after emptying it; `o2cloud trash` lists them",
            not_deleted.len()
        )))
    }
}

/// What `after` still lists of what `before` did: the same item, moved
/// there at the same time (one moved there again since is new; one whose
/// time isn't known can't be told apart, so it's never taken for it).
fn left_from_before(before: &TrashListing, after: &TrashListing) -> Vec<TrashItem> {
    let was: HashSet<(&TrashKind, u64, u64)> = before
        .items
        .iter()
        .filter_map(|i| Some((&i.kind, i.id, i.deleted_ms?)))
        .collect();
    after
        .items
        .iter()
        .filter(|i| {
            i.deleted_ms
                .is_some_and(|ms| was.contains(&(&i.kind, i.id, ms)))
        })
        .cloned()
        .collect()
}

/// Delete for good `items`, what O2 Cloud's empty left of `before`. Each
/// chunk is checked just before it's sent: still in the trash as it was,
/// and not in use. Returns why each one that wasn't sent, or failed, did.
async fn purge_left(
    client: &O2Client,
    auth: &AuthConfig,
    before: &TrashListing,
    items: &[TrashItem],
) -> Result<HashMap<(bool, u64), String>, O2Error> {
    let mut reasons = HashMap::new();
    let key = |i: &TrashItem| (i.kind == TrashKind::Folder, i.id);
    let mut sendable = Vec::new();
    for item in items {
        match item.kind {
            TrashKind::Folder | TrashKind::File => sendable.push(item),
            TrashKind::Unknown(_) => {
                reasons.insert(
                    key(item),
                    "something this version can't delete for good".to_string(),
                );
            }
        }
    }
    let (folders, files): (Vec<&TrashItem>, Vec<&TrashItem>) = sendable
        .into_iter()
        .partition(|i| i.kind == TrashKind::Folder);
    // What is still there, listed once (not once a chunk: thousands of
    // leftovers made as many listings of the whole trash). Each chunk is
    // still checked not to be in use (restored meanwhile) before it goes.
    let still: std::collections::HashSet<(bool, u64)> = match client.trash_items(auth).await {
        Ok(l) if !l.truncated => left_from_before(before, &l).iter().map(key).collect(),
        Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
        _ => {
            for item in files.iter().chain(folders.iter()) {
                reasons.insert(
                    key(item),
                    "the trash couldn't be listed to check it first".to_string(),
                );
            }
            return Ok(reasons);
        }
    };
    for group in [&files, &folders] {
        for chunk in group.chunks(TRASH_CHUNK) {
            let fail = |reasons: &mut HashMap<_, _>, why: &str| {
                for item in chunk {
                    reasons.insert(key(item), why.to_string());
                }
            };
            let here: Vec<&TrashItem> = chunk
                .iter()
                .copied()
                .filter(|i| still.contains(&key(i)))
                .collect();
            let live = match in_use(client, auth, &here).await {
                Ok(live) => live,
                Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
                Err(e) => {
                    fail(
                        &mut reasons,
                        &format!("couldn't check it isn't in use: {}", e),
                    );
                    continue;
                }
            };
            let send: Vec<&TrashItem> = here
                .into_iter()
                .filter(|i| {
                    if live.contains(&key(i)) {
                        reasons.insert(key(i), "in use again (restored meanwhile?)".into());
                        false
                    } else {
                        true
                    }
                })
                .collect();
            if send.is_empty() {
                continue;
            }
            match client.purge_trashed(&send, auth).await {
                Ok(()) => {}
                Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
                Err(e) => {
                    for item in &send {
                        reasons.insert(key(item), e.to_string());
                    }
                }
            }
        }
    }
    Ok(reasons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_outcome_items() {
        let item = |id| TrashItem {
            id,
            kind: TrashKind::File,
            name: format!("f{id}"),
            mediatype: None,
            size: None,
            deleted_ms: None,
            origin: None,
        };
        let outcome = Outcome {
            done: vec![entry(&item(1))],
            failed: vec![failed_entry(&item(2), "gone meanwhile", None)],
            verified: true,
            first_error: None,
        };
        let items = outcome_items(&outcome, "restored");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["action"], "restored");
        assert_eq!(items[0]["ids"], serde_json::json!([1]));
        assert_eq!(items[1]["action"], "failed");
        assert_eq!(items[1]["error"]["message"], "gone meanwhile");
        assert_eq!(error_text(&items[1]), "gone meanwhile");
        // The request's own error, when that is what failed it.
        let cause =
            O2Error::api_status(reqwest::StatusCode::SERVICE_UNAVAILABLE, "busy").item_json();
        let e = failed_entry(&item(3), cause["message"].as_str().unwrap(), Some(&cause));
        assert_eq!(e["error"]["status"], 503);
        assert_eq!(e["error"], cause);
    }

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
        // A huge limit doesn't overflow.
        assert_eq!(expires_ms(&a, Some(u64::MAX / 1000)), None);
        a.deleted_ms = Some(u64::MAX - 10);
        assert_eq!(expires_ms(&a, Some(1)), None);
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
        assert!(outcome_error(&mut o, "x").is_none());
        o.failed
            .push(failed_entry(&item(1, TrashKind::File), "boom", None));
        assert!(matches!(outcome_error(&mut o, "x"), Some(O2Error::Api(_))));
        // All failed: the request's own error, so its exit code says
        // whether to try again.
        o.first_error = Some(O2Error::Stalled("net".into()));
        assert!(matches!(
            outcome_error(&mut o, "x"),
            Some(O2Error::Stalled(_))
        ));
        o.first_error = Some(O2Error::Stalled("net".into()));
        o.done.push(entry(&item(2, TrashKind::File)));
        assert!(matches!(
            outcome_error(&mut o, "x"),
            Some(O2Error::Partial(_))
        ));
    }

    #[test]
    fn test_fate() {
        let no = "not back";
        // Still in the trash: failed, with the request's error if any.
        assert_eq!(
            fate(Some(true), None, Some(true), no),
            Err("still in the trash".into())
        );
        assert_eq!(fate(Some(true), Some("E"), None, no), Err("E".into()));
        // Gone and confirmed: done, even if the request answered an error.
        assert_eq!(fate(Some(false), None, Some(true), no), Ok(()));
        assert_eq!(fate(Some(false), Some("E"), Some(true), no), Ok(()));
        // Gone but not where it should be: something else did it.
        assert_eq!(fate(Some(false), None, Some(false), no), Err(no.into()));
        assert_eq!(
            fate(Some(false), Some("E"), Some(false), no),
            Err(no.into())
        );
        // Nothing to check with: the request's answer decides.
        assert_eq!(fate(Some(false), None, None, no), Ok(()));
        assert_eq!(fate(Some(false), Some("E"), None, no), Err("E".into()));
        assert_eq!(fate(None, None, Some(false), no), Ok(()));
        assert_eq!(fate(None, Some("E"), Some(true), no), Err("E".into()));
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
            "1 folder(s), with everything in them, and 1 file(s) (10 B in the files)"
        );
        assert_eq!(
            describe(&[item(1, TrashKind::Folder)]),
            "1 folder(s), with everything in them, and 0 file(s)"
        );
        assert_eq!(
            describe(&[item(2, TrashKind::File)]),
            "0 folder(s) and 1 file(s) (10 B in the files)"
        );
    }

    #[test]
    fn test_left_from_before() {
        let before = listing(vec![
            item(1, TrashKind::File),
            item(2, TrashKind::Folder),
            item(3, TrashKind::File),
        ]);
        let mut again = item(3, TrashKind::File);
        again.deleted_ms = Some(9_000); // restored and trashed again since
        let after = listing(vec![
            item(1, TrashKind::File),
            item(2, TrashKind::File), // another kind: not it
            again,
            item(4, TrashKind::Folder), // new
        ]);
        let left = left_from_before(&before, &after);
        assert_eq!(
            left.iter()
                .map(|i| (i.id, i.kind.clone()))
                .collect::<Vec<_>>(),
            vec![(1, TrashKind::File)]
        );
        assert!(left_from_before(&before, &listing(vec![])).is_empty());
        // Without a time it can't be told from one trashed again: never
        // taken for it.
        let mut timeless = item(5, TrashKind::File);
        timeless.deleted_ms = None;
        assert!(
            left_from_before(&listing(vec![timeless.clone()]), &listing(vec![timeless])).is_empty()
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
