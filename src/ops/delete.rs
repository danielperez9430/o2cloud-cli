use super::*;

// ------------------------------------------------------------------
// Delete
// ------------------------------------------------------------------

/// Delete a file or folder.  `target` can be a numeric ID, a folder path,
/// a file path (e.g. `/docs/a.txt`), or a bare file name if it is unique.
/// With `--recursive`, deletes a folder and all its contents; unless
/// `assume_yes` is set, this prompts for confirmation first.
pub async fn delete_target(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    recursive: bool,
    assume_yes: bool,
    folders: &[crate::api::FolderEntry],
) -> Result<serde_json::Value, O2Error> {
    let Lookup { media, .. } =
        media_for_target(client, auth, target, folders, Needs::ItemAndFolderContents).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    // What was deleted, as an item of the output for programs.
    let file_path = |m: &crate::api::MediaItem, name: &str| {
        let folder = m
            .folderid
            .filter(|f| folder_name.contains_key(f))
            .map(|f| resolve_path(f, &folder_name, folders))
            .unwrap_or_else(|| "/".into());
        super::join_path(&folder, name)
    };
    match resolve_item(target, folders, &folder_name, &media)? {
        Item::Folder(id) => {
            let path = resolve_path(id, &folder_name, folders);
            let mut done = super::manage::Trashed::default();
            let deleted = delete_folder_checked(
                client,
                auth,
                id,
                folders,
                &folder_name,
                &media,
                recursive,
                assume_yes,
                &mut done,
            )
            .await;
            match deleted {
                Ok(()) => Ok(serde_json::json!({
                    "kind": "folder", "action": "deleted", "ids": [id],
                    "name": folder_name.get(&id), "path": path,
                })),
                // Failed halfway: what already went to the trash is said
                // (`action: failed`, with `trashed`), not "nothing".
                Err(e)
                    if done != super::manage::Trashed::default()
                        && !matches!(e, O2Error::SessionExpired | O2Error::Cancelled) =>
                {
                    Ok(serde_json::json!({
                        "kind": "folder", "action": "failed", "ids": [id],
                        "name": folder_name.get(&id), "path": path,
                        "trashed": { "files": done.files, "folders": done.folders },
                        "error": e.item_json(),
                    }))
                }
                Err(e) => Err(e),
            }
        }
        Item::File(item) => {
            delete_file(client, auth, item).await?;
            let name = item.name.as_deref().unwrap_or("?");
            Ok(serde_json::json!({
                "kind": "file", "action": "deleted", "ids": [item.id],
                "name": name, "path": file_path(item, name), "folderid": item.folderid,
            }))
        }
        Item::Parts(name, parts) => {
            let ids: Vec<u64> = parts.iter().map(|p| p.id).collect();
            crate::info!("→ Deleting {} ({} parts)...", name, ids.len());
            delete_files_batched(client, auth, &ids).await?;
            crate::info!("✓ Deleted {} ({} parts)", name, ids.len());
            Ok(serde_json::json!({
                "kind": "file", "action": "deleted", "ids": ids,
                "name": name, "path": file_path(parts[0], &name), "folderid": parts[0].folderid,
            }))
        }
    }
}

/// A file or folder named on the command line.
pub(super) enum Item<'a> {
    Folder(u64),
    File(&'a crate::api::MediaItem),
    /// A file uploaded in parts, named by its own name (`big.iso` for
    /// `big.iso.001`…): the name and its parts in order.
    Parts(String, Vec<&'a crate::api::MediaItem>),
}

/// Refuse a part of a file the CLI uploaded in parts named on its own
/// (by name or path, not by ID): acting on it alone breaks the file.
pub(super) fn refuse_lone_part(
    item: &crate::api::MediaItem,
    media: &[crate::api::MediaItem],
) -> Result<(), O2Error> {
    let Some((base, n)) = item.name.as_deref().and_then(split_part_name) else {
        return Ok(());
    };
    let siblings = || media.iter().filter(|m| m.folderid == item.folderid);
    // A file of its own named `base` makes `base.NNN` plain files.
    if siblings().any(|m| m.name.as_deref() == Some(base)) {
        return Ok(());
    }
    let first_name = part_name(base, 1);
    let Some(first) = siblings().find(|m| m.name.as_deref() == Some(first_name.as_str())) else {
        return Ok(());
    };
    match file_parts(first, base, siblings()) {
        Ok(parts) if made_by_cli(&parts) && parts.iter().any(|p| p.id == item.id) => {
            Err(O2Error::Invalid(format!(
                "{} is part {} of {} of {}, which was uploaded in parts: on its own \
                 it would break {}. Name `{}` to act on the whole file, or use this \
                 part's ID ({}) for this part only",
                item.name.as_deref().unwrap_or("?"),
                n,
                parts.len(),
                base,
                base,
                base,
                item.id
            )))
        }
        _ => Ok(()),
    }
}

/// Apply a change to each part in turn: `change` gives the part's name
/// then and the change. If one fails, the ones done are put back as
/// `undo` says (as far as possible), so the file isn't left split.
pub(super) async fn update_parts(
    client: &O2Client,
    auth: &AuthConfig,
    parts: &[&crate::api::MediaItem],
    change: impl Fn(&crate::api::MediaItem) -> (String, serde_json::Value),
    undo: impl Fn(&crate::api::MediaItem) -> (String, serde_json::Value),
) -> Result<(), O2Error> {
    for (i, part) in parts.iter().enumerate() {
        let (name, changes) = change(part);
        if let Err(e) = client.update_file(part.id, &name, changes, auth).await {
            for done in &parts[..i] {
                let (name, changes) = undo(done);
                let _ = client.update_file(done.id, &name, changes, auth).await;
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Whether `files` has a file named `name`, or a part of one (`name.NNN`),
/// other than the files `own`.
pub(super) fn name_taken(files: &[crate::api::MediaItem], name: &str, own: &[u64]) -> bool {
    files.iter().any(|m| {
        !own.contains(&m.id)
            && m.name
                .as_deref()
                .is_some_and(|n| n == name || part_number(name, n).is_some())
    })
}

/// What a command can be given, which decides how much of the account
/// `media_for_target` lists.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Needs {
    /// Only a file (`download`); a folder ID or path is looked up as a
    /// file name.
    File,
    /// A file, or a folder whose files the command doesn't use.
    Item,
    /// A file, or a folder whose files it does use (`rm` shows and
    /// deletes them).
    ItemAndFolderContents,
}

/// The files `media_for_target` found: the whole account, or with
/// `complete` false only the target (or nothing, for a folder ID).
pub(super) struct Lookup {
    pub(super) media: Vec<crate::api::MediaItem>,
    pub(super) complete: bool,
}

/// How long `media_for_target` waits for a new upload to show up, and
/// how long it waits between asking: from the first delay, each 1.5
/// times the last, up to the longest (about 11 requests in 60 s).
pub(super) const NEW_UPLOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
pub(super) const NEW_UPLOAD_FIRST_POLL: std::time::Duration = std::time::Duration::from_secs(1);
pub(super) const NEW_UPLOAD_LONGEST_POLL: std::time::Duration = std::time::Duration::from_secs(8);

/// How far back the change log is searched for a deletion of an unlisted
/// ID: from a day before the latest upload listed, but no more than 30
/// days back, to keep the answer small.
pub(super) const DELETED_LOOKBACK_MS: u64 = 24 * 3600 * 1000;
pub(super) const DELETED_MAX_LOOKBACK_MS: u64 = 30 * 24 * 3600 * 1000;

/// The files in `folder` (`None`: the photos and videos with no folder),
/// to check a name there: taken from `media` if it is `complete` (the
/// whole account), otherwise asked for.
pub(super) async fn files_in(
    client: &O2Client,
    auth: &AuthConfig,
    folder: Option<u64>,
    media: &[crate::api::MediaItem],
    complete: bool,
) -> Result<Vec<crate::api::MediaItem>, O2Error> {
    let listed;
    let media = match (complete, folder) {
        (true, _) => media,
        (false, Some(id)) => return client.get_folder_media(id, auth).await,
        (false, None) => {
            listed = client.get_all_media(auth).await?;
            &listed
        }
    };
    Ok(media
        .iter()
        .filter(|m| m.folderid == folder)
        .cloned()
        .collect())
}

/// The files needed to resolve `target`. Listing every file takes seconds
/// on a large account, so this lists as little as `resolve_item` (or, for
/// `Needs::File`, `download_file`) needs to resolve `target` the same way:
/// - a folder ID or path: nothing, unless the command uses its files;
/// - a file ID: that one file, asked for by ID;
/// - a file path (`/docs/a.txt`): the files in its folder.
///
/// A bare name, which may be any file in the account, lists everything
/// (`listed_media`), as does anything the shortcuts don't find.
pub(super) async fn media_for_target(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    folders: &[crate::api::FolderEntry],
    needs: Needs,
) -> Result<Lookup, O2Error> {
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    let shallow = |media| Lookup {
        media,
        complete: false,
    };
    match typed_id(target) {
        // That file, asked for by ID; not found, the listing (which waits
        // for a new upload).
        // Too large to be an ID: nothing to ask for or wait for.
        Some((IdKind::File, u64::MAX)) => return Ok(shallow(Vec::new())),
        Some((IdKind::File, id)) => {
            if let Some(item) = client.get_media_by_id(id, auth).await.ok().flatten() {
                return Ok(shallow(vec![item]));
            }
            return Ok(Lookup {
                media: listed_media(client, auth, target, folders).await?,
                complete: true,
            });
        }
        // A folder's files are listed only if the command uses them.
        Some((IdKind::Folder, id))
            if needs == Needs::ItemAndFolderContents && folder_name.contains_key(&id) => {}
        // Not a file (or no such folder): no files needed to say so.
        Some(_) => return Ok(shallow(Vec::new())),
        None => {}
    }
    // In `resolve_item`'s order: folder ID, file ID, folder path or name.
    let numeric = target.parse::<u64>().ok();
    let folder_id = numeric.filter(|id| folder_name.contains_key(id));
    let by_id = match numeric {
        // Not found (or an error): left to the listing, which also
        // resolves numeric names and waits for new uploads.
        Some(id) if folder_id.is_none() => client.get_media_by_id(id, auth).await.ok().flatten(),
        _ => None,
    };
    let is_folder = needs != Needs::File
        && by_id.is_none()
        && (folder_id.is_some()
            || resolve_target(Some(target.to_string()), folders, &folder_name).is_ok());
    let shortcut = if let Some(item) = by_id {
        Some(vec![item])
    } else if is_folder {
        (needs == Needs::Item).then(Vec::new)
    } else if let Some((dir, name)) = target.rsplit_once('/') {
        let dir = if dir.is_empty() { "/" } else { dir };
        match resolve_target(Some(dir.to_string()), folders, &folder_name) {
            Ok(folder_id) => {
                let media = client.get_folder_media(folder_id, auth).await?;
                // As `find_file` matches: the name as O2 Cloud keeps it.
                let key = crate::util::match_key(name);
                let has = |k: &str| {
                    media.iter().any(|m| {
                        m.name
                            .as_deref()
                            .is_some_and(|n| crate::util::match_key(n) == k)
                    })
                };
                // The folder's listing shows a new upload only after
                // 10–60 s, and the parts of a split file one by one, while
                // `ls` already lists what this CLI uploaded (see
                // `cache::note_uploaded`): if the file isn't there as such
                // and uploads to this folder are still pending, the
                // account's listing (brought up to date first) has it.
                if has(&key) {
                    Some(media)
                } else if crate::cache::provisional_in(&auth.msisdn, folder_id) {
                    None
                } else {
                    // Without a cache nothing is provisional, but what
                    // this CLI uploaded here in the last few minutes under
                    // that name (or as its parts) is known as sent. The
                    // server doesn't return it yet, even by ID, but its
                    // change log already tells which were deleted since.
                    let recent: Vec<(u64, crate::cache::CachedItem)> =
                        crate::cache::recent_in(&auth.msisdn, folder_id)
                            .into_iter()
                            .filter(|(_, r)| {
                                r.name
                                    .as_deref()
                                    .map(crate::util::match_key)
                                    .is_some_and(|n| n == key || part_number(&key, &n).is_some())
                                    && !media.iter().any(|m| m.id == r.id)
                            })
                            .collect();
                    let mut media = media;
                    if let Some(first) = recent.iter().map(|(at, _)| *at).min() {
                        // A margin for the difference between this clock
                        // and the server's.
                        let from = first.saturating_sub(300) * 1000;
                        let deleted: HashSet<u64> = client
                            .deleted_since(from, auth)
                            .await?
                            .into_iter()
                            .collect();
                        media.extend(
                            recent
                                .iter()
                                .filter(|(_, r)| !deleted.contains(&r.id))
                                .map(|(_, r)| crate::api::MediaItem::from_cached(r)),
                        );
                    }
                    Some(media)
                }
            }
            // No such folder: `find_file` says so without a listing.
            Err(_) => Some(Vec::new()),
        }
    } else {
        None
    };
    Ok(match shortcut {
        Some(media) => Lookup {
            media,
            complete: false,
        },
        None => Lookup {
            media: listed_media(client, auth, target, folders).await?,
            complete: true,
        },
    })
}

/// The account's files, for resolving `target`. The listing shows a new
/// upload only after 10–40 s, so a numeric `target` that is neither a
/// folder in `folders`, a listed file nor the name of one, but is newer
/// than every listed file (media IDs only grow), is asked for by ID until
/// it shows up: `rm`, `mv` & co. then work on the ID `upload` just printed.
pub(super) async fn listed_media(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    folders: &[crate::api::FolderEntry],
) -> Result<Vec<crate::api::MediaItem>, O2Error> {
    let mut media = client.get_all_media(auth).await?;
    // `file:<id>` is only a file: no folder or name stands for it.
    let (id, typed) = match typed_id(target) {
        Some((IdKind::File, id)) => (id, true),
        Some(_) => return Ok(media),
        None => match target.parse::<u64>() {
            Ok(id) => (id, false),
            Err(_) => return Ok(media),
        },
    };
    let known = (!typed && folders.iter().any(|f| f.id == id)) || media.iter().any(|m| m.id == id);
    let newest = media.iter().map(|m| m.id).max().unwrap_or(0);
    if known || id <= newest {
        return Ok(media);
    }
    // A folder or file *named* like the number (e.g. `2024`) wins, as in
    // `resolve_item`, without waiting.
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    let is_name = !typed
        && (resolve_target(Some(target.to_string()), folders, &folder_name).is_ok()
            || !matches!(
                find_file(target, folders, &folder_name, &media),
                Err(O2Error::NotFound(_))
            ));
    if is_name {
        return Ok(media);
    }
    // A file deleted since is in the change log: no use waiting for it.
    let now_ms = crate::config::now_unix() * 1000;
    let latest_upload = media.iter().filter_map(|m| m.date).max().unwrap_or(0);
    let from = latest_upload
        .saturating_sub(DELETED_LOOKBACK_MS)
        .max(now_ms.saturating_sub(DELETED_MAX_LOOKBACK_MS));
    if client
        .was_deleted_since(id, from, auth)
        .await
        .unwrap_or(false)
    {
        return Ok(media);
    }

    let start = std::time::Instant::now();
    let mut delay = NEW_UPLOAD_FIRST_POLL;
    loop {
        match client.get_media_by_id(id, auth).await {
            Ok(Some(item)) => {
                media.push(item);
                return Ok(media);
            }
            Ok(None) => {}
            // Leave it to the usual lookup to say it wasn't found.
            Err(_) => return Ok(media),
        }
        if start.elapsed() >= crate::testing::wait(NEW_UPLOAD_WAIT) {
            return Ok(media);
        }
        if delay == NEW_UPLOAD_FIRST_POLL {
            crate::info!(
                "  {} isn't listed yet; waiting up to {} s in case it was just uploaded...",
                id,
                NEW_UPLOAD_WAIT.as_secs()
            );
        }
        tokio::time::sleep(crate::testing::wait(delay)).await;
        delay = (delay * 3 / 2).min(NEW_UPLOAD_LONGEST_POLL);
    }
}

/// Resolve `target` to a folder or a file: `folder:<id>` or `file:<id>`
/// is that one only (see `typed_id`). Otherwise tried in order: a numeric
/// folder ID, a numeric file ID, a folder path/name, then a file path or
/// unique file name (see `find_file`).
pub(super) fn resolve_item<'a>(
    target: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    media: &'a [crate::api::MediaItem],
) -> Result<Item<'a>, O2Error> {
    // `folder:<id>` / `file:<id>`: only that one, or nothing.
    match typed_id(target) {
        Some((IdKind::Folder, id)) => {
            return if folder_name.contains_key(&id) {
                Ok(Item::Folder(id))
            } else {
                Err(super::no_such(IdKind::Folder, id))
            }
        }
        Some((IdKind::File, id)) => {
            return media
                .iter()
                .find(|m| m.id == id)
                .map(Item::File)
                .ok_or_else(|| super::no_such(IdKind::File, id))
        }
        Some((IdKind::Link, _)) => {
            return Err(O2Error::Invalid(format!(
                "'{}': a link ID is for `o2cloud unshare`; give a file or a folder \
                 (an ID, file:<id>, folder:<id> or a path)",
                target
            )))
        }
        None => {}
    }
    // Numeric ID: a folder or a file. If it matches neither, fall through
    // and treat it as a name (e.g. a folder called `2024`).
    if let Ok(id) = target.parse::<u64>() {
        if folder_name.contains_key(&id) {
            return Ok(Item::Folder(id));
        }
        if let Some(item) = media.iter().find(|m| m.id == id) {
            return Ok(Item::File(item));
        }
    }
    // The name as given: what is deleted, shared or moved is never a
    // folder whose name only differs in case (a file of that very name
    // goes first).
    match resolve_folder(Some(target.to_string()), folders, folder_name, false) {
        Ok(folder_id) => return Ok(Item::Folder(folder_id)),
        Err(e @ O2Error::Ambiguous(_)) => return Err(e),
        Err(_) => {}
    }
    let found = find_item(target, folders, folder_name, media);
    // Not found as given: if a folder differs only in case, say which.
    if let Err(O2Error::NotFound(msg)) = &found {
        match resolve_folder(Some(target.to_string()), folders, folder_name, true) {
            Ok(id) => {
                return Err(O2Error::NotFound(format!(
                    "{} (there is {}/, which differs in case: give its exact name)",
                    msg,
                    resolve_path(id, folder_name, folders)
                )))
            }
            Err(e @ O2Error::Ambiguous(_)) => return Err(e),
            Err(_) => {}
        }
    }
    found
}

/// A file (or a file uploaded in parts) by its ID, path or name.
fn find_item<'a>(
    target: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    media: &'a [crate::api::MediaItem],
) -> Result<Item<'a>, O2Error> {
    match find_file(target, folders, folder_name, media) {
        Ok(item) => {
            refuse_lone_part(item, media)?;
            Ok(Item::File(item))
        }
        // No such file, but maybe it went up in parts.
        Err(O2Error::NotFound(msg)) => {
            let first = match find_file(&part_name(target, 1), folders, folder_name, media) {
                Ok(first) => first,
                Err(O2Error::NotFound(_)) => return Err(O2Error::NotFound(msg)),
                Err(e) => return Err(e),
            };
            let base = target.rsplit('/').next().unwrap_or(target);
            Ok(Item::Parts(
                base.to_string(),
                file_parts(first, base, media)?,
            ))
        }
        Err(e) => Err(e),
    }
}

/// Full cloud path of a file, e.g. `/docs/a.txt`.
pub(super) fn file_path(
    item: &crate::api::MediaItem,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
) -> String {
    let dir = item
        .folderid
        .map(|fid| resolve_path(fid, folder_name, folders))
        .unwrap_or_else(|| "/".into());
    let name = item.name.as_deref().unwrap_or("?");
    if dir == "/" {
        format!("/{}", name)
    } else {
        format!("{}/{}", dir, name)
    }
}

/// Error for operations the web client does differently for folders and
/// that the CLI doesn't support yet.
pub(super) fn folder_unsupported(what: &str) -> O2Error {
    O2Error::Invalid(format!("{} folders isn't supported yet (only files)", what))
}
