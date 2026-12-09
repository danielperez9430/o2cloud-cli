use super::*;

// ------------------------------------------------------------------
// Move & rename
// ------------------------------------------------------------------

/// Move a file or folder into another folder.
pub async fn move_item(
    client: &O2Client,
    auth: &AuthConfig,
    source: &str,
    destination: &str,
) -> Result<(), O2Error> {
    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, complete } =
        media_for_target(client, auth, source, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let item = match resolve_item(source, &folders, &folder_name, &media)? {
        Item::File(item) => item,
        Item::Folder(id) => {
            return move_folder(client, auth, id, destination, &folders, &folder_name).await
        }
        Item::Parts(name, parts) => {
            let dest_id = resolve_target(Some(destination.to_string()), &folders, &folder_name)?;
            let dest_path = resolve_path(dest_id, &folder_name, &folders);
            let ids: Vec<u64> = parts.iter().map(|p| p.id).collect();
            let from = file_path(parts[0], &folders, &folder_name);
            let from = from.strip_suffix(".001").unwrap_or(&from).to_string();
            let to = join_path(&dest_path, &name);
            if parts[0].folderid == Some(dest_id) {
                crate::info!("{} is already in {}", name, dest_path);
                changed_item(
                    "file",
                    "skipped",
                    &ids,
                    &name,
                    &to,
                    Some(dest_id),
                    &from,
                    &name,
                );
                return Ok(());
            }
            let there = files_in(client, auth, Some(dest_id), &media, complete).await?;
            if name_taken(&there, &name, &ids) {
                return Err(O2Error::Conflict(format!(
                    "{} already has a file named '{}' (or parts of one)",
                    dest_path, name
                )));
            }
            let part = |p: &crate::api::MediaItem| p.name.clone().unwrap_or_default();
            update_parts(
                client,
                auth,
                &parts,
                |p| (part(p), serde_json::json!({ "folderid": dest_id })),
                |p| (part(p), serde_json::json!({ "folderid": p.folderid })),
            )
            .await?;
            crate::info!("✓ Moved {} ({} parts) → {}", name, parts.len(), dest_path);
            changed_item(
                "file",
                "moved",
                &ids,
                &name,
                &to,
                Some(dest_id),
                &from,
                &name,
            );
            return Ok(());
        }
    };
    let dest_id = resolve_target(Some(destination.to_string()), &folders, &folder_name)?;
    let dest_path = resolve_path(dest_id, &folder_name, &folders);
    let from = file_path(item, &folders, &folder_name);
    let name = item.name.as_deref().unwrap_or("?");
    let to = join_path(&dest_path, name);

    if item.folderid == Some(dest_id) {
        crate::info!("{} is already in {}", from, dest_path);
        changed_item(
            "file",
            "skipped",
            &[item.id],
            name,
            &to,
            Some(dest_id),
            &from,
            name,
        );
        return Ok(());
    }
    if files_in(client, auth, Some(dest_id), &media, complete)
        .await?
        .iter()
        .any(|m| m.name == item.name)
    {
        return Err(O2Error::Conflict(format!(
            "{} already has a file named '{}'",
            dest_path,
            item.name.as_deref().unwrap_or("?")
        )));
    }

    client
        .update_file(
            item.id,
            item.name.as_deref().unwrap_or(""),
            serde_json::json!({ "folderid": dest_id }),
            auth,
        )
        .await?;
    crate::info!("✓ Moved {} → {}", from, dest_path);
    changed_item(
        "file",
        "moved",
        &[item.id],
        name,
        &to,
        Some(dest_id),
        &from,
        name,
    );
    Ok(())
}

/// A file or folder moved or renamed, as an item of the output for
/// programs: where it is now, and `from` where it was.
#[allow(clippy::too_many_arguments)]
pub(super) fn changed_item(
    kind: &str,
    action: &str,
    ids: &[u64],
    name: &str,
    path: &str,
    folderid: Option<u64>,
    from_path: &str,
    from_name: &str,
) {
    crate::output::item(&changed_value(
        kind, action, ids, name, path, folderid, from_path, from_name,
    ));
}

#[allow(clippy::too_many_arguments)]
pub(super) fn changed_value(
    kind: &str,
    action: &str,
    ids: &[u64],
    name: &str,
    path: &str,
    folderid: Option<u64>,
    from_path: &str,
    from_name: &str,
) -> serde_json::Value {
    let mut item = serde_json::json!({
        "kind": kind, "action": action, "ids": ids, "name": name,
        "path": path, "folderid": folderid,
    });
    if action == "skipped" {
        item["reason"] = "same".into();
    } else {
        item["from"] = serde_json::json!({ "path": from_path, "name": from_name });
    }
    item
}

/// Move folder `folder_id` (and everything in it) into `destination`.
pub(super) async fn move_folder(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    destination: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
) -> Result<(), O2Error> {
    if is_root_folder(folder_id, folders) {
        return Err(O2Error::Invalid("refusing to move the root folder".into()));
    }
    let folder = folders
        .iter()
        .find(|f| f.id == folder_id)
        .ok_or_else(|| O2Error::NotFound(format!("folder {}", folder_id)))?;
    let dest_id = resolve_target(Some(destination.to_string()), folders, folder_name)?;
    let from = resolve_path(folder_id, folder_name, folders);
    let dest_path = resolve_path(dest_id, folder_name, folders);

    let to = join_path(&dest_path, &folder.name);
    let done = |action: &str| {
        changed_item(
            "folder",
            action,
            &[folder_id],
            &folder.name,
            &to,
            Some(dest_id),
            &from,
            &folder.name,
        )
    };
    if folder.parentid == dest_id {
        crate::info!("{}/ is already in {}", from, dest_path);
        done("skipped");
        return Ok(());
    }
    if subtree_ids(folder_id, folders).contains(&dest_id) {
        return Err(O2Error::Invalid(format!(
            "can't move {}/ into itself ({})",
            from, dest_path
        )));
    }
    if folders
        .iter()
        .any(|f| f.parentid == dest_id && f.name == folder.name)
    {
        return Err(O2Error::Conflict(format!(
            "{} already has a folder named '{}'",
            dest_path, folder.name
        )));
    }

    client
        .update_folder(folder_id, &folder.name, dest_id, auth)
        .await?;
    crate::info!("✓ Moved {}/ → {}", from, dest_path);
    done("moved");
    Ok(())
}

/// The extension of a file name (`None` if it has none). Case matters:
/// the server keeps `.JPG` when asked to rename to `.jpg`.
pub(super) fn file_extension(name: &str) -> Option<&std::ffi::OsStr> {
    Path::new(name).extension()
}

/// Check a bare file or folder name given on the command line.
pub(super) fn validate_name(name: &str) -> Result<&str, O2Error> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return Err(O2Error::Invalid(format!(
            "invalid name '{}' (use `o2cloud mv` to move between folders)",
            name
        )));
    }
    Ok(name)
}

/// Rename a file or folder (the new name is a bare name, not a path).
pub async fn rename_item(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    new_name: &str,
) -> Result<(), O2Error> {
    let new_name = validate_name(new_name)?;

    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, complete } =
        media_for_target(client, auth, target, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let item = match resolve_item(target, &folders, &folder_name, &media)? {
        Item::File(item) => item,
        Item::Folder(id) => {
            return rename_folder(client, auth, id, new_name, &folders, &folder_name).await
        }
        Item::Parts(name, parts) => {
            // Each part keeps its `.NNN`, which is the extension the
            // server keeps: only the name before it changes.
            if let Some(problem) = crate::api::file_name_problem(&part_name(new_name, 1)) {
                return Err(O2Error::Invalid(format!(
                    "its parts can't be named so ({}.001): {}",
                    new_name, problem
                )));
            }
            let ids: Vec<u64> = parts.iter().map(|p| p.id).collect();
            if name == new_name {
                let from = file_path(parts[0], &folders, &folder_name);
                let from = from.strip_suffix(".001").unwrap_or(&from).to_string();
                crate::info!("{} is already called '{}'", from, new_name);
                changed_item(
                    "file",
                    "skipped",
                    &ids,
                    new_name,
                    &from,
                    parts[0].folderid,
                    &from,
                    &name,
                );
                return Ok(());
            }
            let there = files_in(client, auth, parts[0].folderid, &media, complete).await?;
            if name_taken(&there, new_name, &ids) {
                return Err(O2Error::Conflict(format!(
                    "a file named '{}' (or parts of one) already exists there",
                    new_name
                )));
            }
            let numbered = |p: &crate::api::MediaItem, base: &str| {
                let n = p
                    .name
                    .as_deref()
                    .and_then(|n| part_number(&name, n))
                    .unwrap_or(0);
                part_name(base, n)
            };
            update_parts(
                client,
                auth,
                &parts,
                |p| {
                    let new = numbered(p, new_name);
                    (numbered(p, &name), serde_json::json!({ "name": new }))
                },
                |p| {
                    let old = numbered(p, &name);
                    (numbered(p, new_name), serde_json::json!({ "name": old }))
                },
            )
            .await?;
            crate::info!("✓ Renamed {} → {} ({} parts)", name, new_name, parts.len());
            let from = file_path(parts[0], &folders, &folder_name);
            let from = from.strip_suffix(".001").unwrap_or(&from).to_string();
            let folder = from
                .rsplit_once('/')
                .map(|(f, _)| f)
                .filter(|f| !f.is_empty());
            let to = join_path(folder.unwrap_or("/"), new_name);
            changed_item(
                "file",
                "renamed",
                &ids,
                new_name,
                &to,
                parts[0].folderid,
                &from,
                &name,
            );
            return Ok(());
        }
    };
    let from = file_path(item, &folders, &folder_name);
    // The server keeps a file's extension: it accepts a rename to
    // `notes.txt` for `notes.pdf` but stores `notes.pdf`.
    let current_name = item.name.as_deref().unwrap_or("");
    if file_extension(current_name) != file_extension(new_name) {
        return Err(O2Error::Invalid(format!(
            "{cloud} can't change a file's extension ('{}' → '{}'); \
             download it and upload it under the new name instead",
            current_name,
            new_name,
            cloud = crate::service::name()
        )));
    }
    let folder = from
        .rsplit_once('/')
        .map(|(f, _)| f)
        .filter(|f| !f.is_empty());
    let to = join_path(folder.unwrap_or("/"), new_name);
    // Already so named: nothing to send (as for a folder).
    if current_name == new_name {
        crate::info!("{} is already called '{}'", from, new_name);
        changed_item(
            "file",
            "skipped",
            &[item.id],
            new_name,
            &to,
            item.folderid,
            &from,
            current_name,
        );
        return Ok(());
    }
    if files_in(client, auth, item.folderid, &media, complete)
        .await?
        .iter()
        .any(|m| m.id != item.id && m.name.as_deref() == Some(new_name))
    {
        return Err(O2Error::Conflict(format!(
            "a file named '{}' already exists there",
            new_name
        )));
    }

    client
        .update_file(
            item.id,
            item.name.as_deref().unwrap_or(""),
            serde_json::json!({ "name": new_name }),
            auth,
        )
        .await?;
    crate::info!("✓ Renamed {} → {}", from, new_name);
    changed_item(
        "file",
        "renamed",
        &[item.id],
        new_name,
        &to,
        item.folderid,
        &from,
        current_name,
    );
    Ok(())
}

pub(super) async fn rename_folder(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    new_name: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
) -> Result<(), O2Error> {
    if is_root_folder(folder_id, folders) {
        return Err(O2Error::Invalid(
            "refusing to rename the root folder".into(),
        ));
    }
    let folder = folders
        .iter()
        .find(|f| f.id == folder_id)
        .ok_or_else(|| O2Error::NotFound(format!("folder {}", folder_id)))?;
    let from = resolve_path(folder_id, folder_name, folders);
    let parent = resolve_path(folder.parentid, folder_name, folders);
    let to = join_path(&parent, new_name);
    let done = |action: &str| {
        changed_item(
            "folder",
            action,
            &[folder_id],
            new_name,
            &to,
            Some(folder.parentid),
            &from,
            &folder.name,
        )
    };
    if folder.name == new_name {
        crate::info!("{}/ is already called '{}'", from, new_name);
        done("skipped");
        return Ok(());
    }
    if folders
        .iter()
        .any(|f| f.id != folder_id && f.parentid == folder.parentid && f.name == new_name)
    {
        return Err(O2Error::Conflict(format!(
            "a folder named '{}' already exists there",
            new_name
        )));
    }

    client
        .update_folder(folder_id, new_name, folder.parentid, auth)
        .await?;
    crate::info!("✓ Renamed {}/ → {}/", from, new_name);
    done("renamed");
    Ok(())
}
