use super::*;

// ------------------------------------------------------------------
// Copy / mkdir / quota
// ------------------------------------------------------------------

/// Copy a file into a folder on the server (nothing is downloaded),
/// optionally under a new name; with `recursive`, also a folder with
/// everything in it (`copy_folder`), `jobs` files at a time.
#[allow(clippy::too_many_arguments)]
pub async fn copy_item(
    client: &O2Client,
    auth: &AuthConfig,
    source: &str,
    destination: &str,
    new_name: Option<&str>,
    recursive: bool,
    jobs: usize,
    json: bool,
) -> Result<(), O2Error> {
    let new_name = new_name.map(validate_name).transpose()?;

    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, complete } =
        media_for_target(client, auth, source, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let item = match resolve_item(source, &folders, &folder_name, &media)? {
        Item::File(item) => item,
        Item::Folder(id) if recursive => {
            return copy_folder(
                client,
                auth,
                id,
                &folders,
                &folder_name,
                destination,
                new_name,
                jobs,
                json,
            )
            .await
        }
        Item::Folder(id) => {
            return Err(O2Error::Invalid(format!(
                "{}/ is a folder: use -r to copy it with everything in it",
                resolve_path(id, &folder_name, &folders).trim_end_matches('/')
            )))
        }
        Item::Parts(base, parts) => {
            let dest_id = resolve_target(Some(destination.to_string()), &folders, &folder_name)?;
            let dest_path = resolve_path(dest_id, &folder_name, &folders);
            let name = new_name.unwrap_or(&base);
            if let Some(problem) = crate::api::file_name_problem(&part_name(name, 1)) {
                return Err(O2Error::Invalid(format!(
                    "its parts can't be named so ({}.001): {}",
                    name, problem
                )));
            }
            let there = files_in(client, auth, Some(dest_id), &media, complete).await?;
            if name_taken(&there, name, &[]) {
                return Err(O2Error::Conflict(format!(
                    "{} already has a file named '{}' (or parts of one); use --name to \
                     give the copy another name",
                    dest_path, name
                )));
            }
            let mut ids = Vec::new();
            for (i, part) in parts.iter().enumerate() {
                match client
                    .copy_file(part.id, dest_id, Some(&part_name(name, i + 1)), auth)
                    .await
                {
                    Ok(id) => ids.push(id),
                    Err(e) => {
                        // Half a copy is no copy.
                        if !ids.is_empty() {
                            let _ = delete_files_batched(client, auth, &ids).await;
                        }
                        return Err(e);
                    }
                }
            }
            let to = if dest_path == "/" {
                format!("/{}", name)
            } else {
                format!("{}/{}", dest_path, name)
            };
            crate::info!("✓ Copied {} ({} parts) → {}", base, parts.len(), to);
            if json {
                crate::output::item(&serde_json::json!({
                    "kind": "file",
                    "action": "copied",
                    "ids": ids,
                    "name": name,
                    "path": to,
                    "folderid": dest_id,
                    "source_ids": parts.iter().map(|p| p.id).collect::<Vec<_>>(),
                }));
            }
            return Ok(());
        }
    };
    let dest_id = resolve_target(Some(destination.to_string()), &folders, &folder_name)?;
    let dest_path = resolve_path(dest_id, &folder_name, &folders);
    let from = file_path(item, &folders, &folder_name);
    let name = new_name.or(item.name.as_deref()).unwrap_or("?");

    if files_in(client, auth, Some(dest_id), &media, complete)
        .await?
        .iter()
        .any(|m| m.name.as_deref() == Some(name))
    {
        return Err(O2Error::Conflict(format!(
            "{} already has a file named '{}' (use --name to give the copy another name)",
            dest_path, name
        )));
    }

    let id = client.copy_file(item.id, dest_id, new_name, auth).await?;
    let to = if dest_path == "/" {
        format!("/{}", name)
    } else {
        format!("{}/{}", dest_path, name)
    };
    crate::info!("✓ Copied {} → {} (id:{})", from, to, id);
    if json {
        crate::output::item(&serde_json::json!({
            "kind": "file",
            "action": "copied",
            "ids": [id],
            "name": name,
            "path": to,
            "folderid": dest_id,
            "source_ids": [item.id],
        }));
    }
    Ok(())
}

/// Folders `cp -r` creates at the same time (one level at a time).
const COPY_FOLDERS_AT_ONCE: usize = 4;

/// Copy folder `source` with everything in it into the folder
/// `destination` names, as `new_name` or its own name: its folders are
/// created a level at a time, and each file is copied on the server,
/// `jobs` at a time (nothing is downloaded).
///
/// O2 Cloud has a copy of its own for folders (`POST
/// /sapi/media/folder?action=copy`), but it isn't used: checked live
/// (2026-12-10), after a few copies it answers "Folder copied
/// successfully" having made the folders and none of the files, and
/// goes on so for every folder, while files copied one by one still are.
///
/// Half a copy is no copy: if a folder or file fails, the copy so far
/// goes to the trash, and the error says so.
#[allow(clippy::too_many_arguments)]
async fn copy_folder(
    client: &O2Client,
    auth: &AuthConfig,
    source: u64,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    destination: &str,
    new_name: Option<&str>,
    jobs: usize,
    json: bool,
) -> Result<(), O2Error> {
    use futures_util::StreamExt;

    let from = resolve_path(source, folder_name, folders);
    let from = from.trim_end_matches('/');
    if folders.iter().any(|f| f.id == source && f.name == "/") {
        return Err(O2Error::Invalid(
            "the root folder can't be copied: it would copy the whole account into itself".into(),
        ));
    }
    let dest_id = resolve_target(Some(destination.to_string()), folders, folder_name)?;
    let dest_path = resolve_path(dest_id, folder_name, folders);
    let subtree = super::upload_dir::subtree_folders(folders, source);
    if subtree.contains(&dest_id) {
        return Err(O2Error::Invalid(format!(
            "{}/ can't be copied into itself ({})",
            from, dest_path
        )));
    }
    let own_name = folder_name.get(&source).cloned().unwrap_or_default();
    let name = crate::util::composed(new_name.unwrap_or(&own_name)).into_owned();
    if name.trim().is_empty() {
        return Err(O2Error::Invalid(format!(
            "{}/ has no name; give the copy one with --name",
            from
        )));
    }
    if let Some(problem) = crate::api::folder_name_problem(&name) {
        return Err(O2Error::Invalid(format!(
            "the copy can't be named '{}': {}",
            name, problem
        )));
    }
    let to = join_path(&dest_path, &name);
    if let Some(f) = find_folder_entry(folders, &name, dest_id, false) {
        return Err(O2Error::Conflict(format!(
            "{} already has a folder named '{}' (id:{}); use --name to give the copy another name",
            dest_path, f.name, f.id
        )));
    }
    // The folders inside it, each after its parent (`subtree_folders`
    // goes level by level): they must be creatable as they are named.
    let level_of = |id: u64| super::upload_dir::folder_level(id, folders);
    let source_level = level_of(source);
    let mut levels: std::collections::BTreeMap<usize, Vec<&crate::api::FolderEntry>> =
        Default::default();
    for id in subtree.iter().skip(1) {
        let Some(f) = folders.iter().find(|f| f.id == *id) else {
            continue;
        };
        if let Some(problem) = crate::api::folder_name_problem(&f.name).or_else(|| {
            f.name
                .trim()
                .is_empty()
                .then(|| "it has no name".to_string())
        }) {
            return Err(O2Error::Invalid(format!(
                "{}/ can't be copied: {}",
                resolve_path(f.id, folder_name, folders).trim_end_matches('/'),
                problem
            )));
        }
        levels
            .entry(level_of(f.id) - source_level)
            .or_default()
            .push(f);
    }
    let deepest = level_of(dest_id) + 1 + levels.keys().max().copied().unwrap_or(0);
    if deepest > crate::api::MAX_FOLDER_LEVEL {
        return Err(O2Error::Invalid(format!(
            "the copy would have folders {} levels below the root, and {} takes up to {}",
            deepest,
            crate::service::name(),
            crate::api::MAX_FOLDER_LEVEL
        )));
    }
    if let Some(problem) = folder_room_problem(client, auth, folders, subtree.len()).await {
        return Err(O2Error::Invalid(problem));
    }

    // The files, uploads of the last minutes included: one not listed
    // yet in a folder being copied would be left out.
    let (media, _) = client.get_all_media_settled(auth, SETTLE_WAIT).await?;
    if let Some(id) = subtree
        .iter()
        .find(|id| crate::cache::provisional_in(&auth.msisdn, **id))
    {
        return Err(O2Error::Invalid(format!(
            "files uploaded to {} moments ago still aren't listed, and the copy would lack \
             them: run it again in a few minutes",
            resolve_path(*id, folder_name, folders)
        )));
    }
    let in_tree: HashSet<u64> = subtree.iter().copied().collect();
    let files: Vec<&crate::api::MediaItem> = media
        .iter()
        .filter(|m| m.folderid.is_some_and(|f| in_tree.contains(&f)))
        .collect();
    let bytes: u64 = files.iter().map(|m| m.size.unwrap_or(0)).sum();
    crate::output::start(Some(files.len() as u64), Some(bytes));
    crate::info!(
        "→ Copying {}/ ({}, {} in {}) to {}/...",
        from,
        plural(files.len(), "file", "files"),
        format_size(bytes),
        plural(subtree.len(), "folder", "folders"),
        to
    );

    let top = client.create_folder(&name, dest_id, auth).await?;
    if json {
        crate::output::item(&serde_json::json!({
            "kind": "folder", "action": "created", "ids": [top], "name": name,
            "path": to, "folderid": dest_id, "source_ids": [source],
        }));
    }
    crate::ui::on_cancel(Some(format!(
        "The copy so far is left in {}/: move it to the trash with `o2cloud rm -r folder:{}`",
        to, top
    )));
    let mut made: HashMap<u64, (u64, String)> = HashMap::from([(source, (top, to.clone()))]);
    let mut copied = 0usize;
    let bar = crate::ui::start("Copying", files.len() as u64, bytes);
    let result: Result<(), O2Error> = async {
        for level in levels.values() {
            let made_now = &made;
            let mut created = futures_util::stream::iter(level.iter().map(|f| async move {
                let (parent, parent_path) = &made_now[&f.parentid];
                let id = client.create_folder(&f.name, *parent, auth).await;
                (*f, *parent, join_path(parent_path, &f.name), id)
            }))
            .buffer_unordered(COPY_FOLDERS_AT_ONCE);
            let mut new = Vec::new();
            while let Some((f, parent, path, id)) = created.next().await {
                let id = id.map_err(|e| e.map_message(|m| format!("creating {}/: {}", path, m)))?;
                crate::detail!("  📁 {}/ (created id:{})", path, id);
                if json {
                    crate::output::item(&serde_json::json!({
                        "kind": "folder", "action": "created", "ids": [id], "name": f.name,
                        "path": path, "folderid": parent, "source_ids": [f.id],
                    }));
                }
                new.push((f.id, (id, path)));
            }
            drop(created);
            made.extend(new);
        }
        let made = &made;
        let mut copies = futures_util::stream::iter(files.iter().map(|m| async move {
            let (parent, parent_path) = &made[&m.folderid.unwrap_or_default()];
            let id = client.copy_file(m.id, *parent, None, auth).await;
            (*m, *parent, parent_path, id)
        }))
        .buffer_unordered(jobs.max(1));
        while let Some((m, parent, parent_path, id)) = copies.next().await {
            let name = m.name.as_deref().unwrap_or("?");
            let path = join_path(parent_path, name);
            let id = id.map_err(|e| e.map_message(|msg| format!("copying {}: {}", path, msg)))?;
            copied += 1;
            let size = m.size.unwrap_or(0);
            crate::ui::count_bytes(size);
            crate::ui::file_done(size, true);
            crate::detail!("  ✓ {} (id:{})", path, id);
            if json {
                crate::output::item(&serde_json::json!({
                    "kind": "file", "action": "copied", "ids": [id], "name": name,
                    "path": path, "folderid": parent, "size": size, "source_ids": [m.id],
                }));
            }
        }
        Ok(())
    }
    .await;
    drop(bar);

    if let Err(e) = result {
        // Copies under way when it failed were dropped: the server may
        // still make them, inside the folder that goes to the trash.
        let undone = match client.delete_folder(top, auth).await {
            Ok(()) => format!(
                "; the copy so far ({} of {} files) was moved to the trash",
                copied,
                files.len()
            ),
            Err(_) => format!(
                "; the copy so far ({} of {} files) is left in {}/: move it to the trash with \
                 `o2cloud rm -r folder:{}`",
                copied,
                files.len(),
                to,
                top
            ),
        };
        crate::ui::on_cancel(None);
        return Err(e.map_message(|m| format!("{}{}", m, undone)));
    }
    crate::ui::on_cancel(None);
    crate::info!(
        "✓ Copied {}/ → {}/ (id:{}): {}, {} in {}",
        from,
        to,
        top,
        plural(files.len(), "file", "files"),
        format_size(bytes),
        plural(subtree.len(), "folder", "folders")
    );
    if json {
        crate::output::summary(serde_json::json!({
            "ids": [top],
            "path": to,
            "folderid": dest_id,
            "source_ids": [source],
            "folders": subtree.len(),
            "files": files.len(),
            "bytes": bytes,
        }));
    }
    Ok(())
}

/// Create a folder. `path` is absolute (`/a/b`) or relative to the root
/// (`a/b`). With `parents`, missing parent folders are created too and an
/// existing folder isn't an error, as with `mkdir -p`.
pub async fn make_folder(
    client: &O2Client,
    auth: &AuthConfig,
    path: &str,
    parents: bool,
    json: bool,
) -> Result<(), O2Error> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Err(O2Error::Invalid("the root folder already exists".into()));
    }
    for part in &parts {
        if *part == "." || *part == ".." {
            return Err(O2Error::Invalid(format!("invalid folder name '{}'", part)));
        }
    }

    let folders = client.get_all_folders(auth).await?;
    let mut current = folders
        .iter()
        .find(|f| f.name == "/")
        .map(|f| f.id)
        .ok_or_else(|| O2Error::NotFound("the root folder".into()))?;
    let mut shown = String::new();
    let mut created_n = 0usize;

    for (i, part) in parts.iter().enumerate() {
        shown.push('/');
        shown.push_str(part);
        let last = i == parts.len() - 1;
        // The server treats `Docs` and `docs` as different folders, but
        // the same name with its accents encoded otherwise is the same to
        // a person (#84): found as such, and a new one is made composed.
        match find_folder_entry(&folders, part, current, false) {
            Some(f) if last && !parents => {
                return Err(O2Error::Conflict(format!(
                    "{}/ already exists (id:{})",
                    shown, f.id
                )));
            }
            Some(f) => {
                if json {
                    crate::output::item(&serde_json::json!({
                        "kind": "folder", "action": "exists", "ids": [f.id],
                        "name": f.name, "path": shown, "folderid": current,
                    }));
                }
                current = f.id
            }
            None if !last && !parents => {
                return Err(O2Error::NotFound(format!(
                    "folder {}/ (use -p to create missing parents)",
                    shown
                )));
            }
            None => {
                let name = crate::util::composed(part);
                let parent = current;
                current = client.create_folder(&name, current, auth).await?;
                crate::info!("✓ Created folder {}/ (id:{})", shown, current);
                created_n += 1;
                if json {
                    crate::output::item(&serde_json::json!({
                        "kind": "folder", "action": "created", "ids": [current],
                        "name": name, "path": shown, "folderid": parent,
                    }));
                }
            }
        }
    }
    let created = !folders.iter().any(|f| f.id == current);
    if !created {
        crate::info!("{}/ already exists (id:{})", shown, current);
    }
    if json {
        crate::output::summary(serde_json::json!({ "created": created_n }));
    }
    Ok(())
}

/// The storage space for the output for programs: what is in the trash
/// as `trash` (O2 Cloud's `softdeleted`).
pub fn space_json(space: crate::api::StorageSpace) -> serde_json::Value {
    serde_json::json!({
        "quota": space.quota,
        "used": space.used,
        "free": space.free,
        "trash": space.softdeleted,
        "nolimit": space.nolimit,
    })
}

/// Print the storage quota and usage.
pub async fn show_quota(client: &O2Client, auth: &AuthConfig, json: bool) -> Result<(), O2Error> {
    // The limits are extra: quota works without them.
    let (space, limits) = tokio::join!(client.storage_space(auth), client.account_limits(auth));
    let space = space?;
    let limits = limits.unwrap_or_default();
    if json {
        let mut v = space_json(space);
        v["limits"] = serde_json::json!(limits);
        crate::output::summary(v);
        return Ok(());
    }
    if space.nolimit {
        println!("Used:   {} (no storage limit)", format_size(space.used));
    } else {
        let pct = if space.quota > 0 {
            space.used as f64 * 100.0 / space.quota as f64
        } else {
            0.0
        };
        println!(
            "Used:   {} of {} ({:.1}%)",
            format_size(space.used),
            format_size(space.quota),
            pct
        );
        println!("Free:   {}", format_size(space.free));
    }
    match limits.trash_expiry_minutes {
        Some(minutes) => println!(
            "Trash:  {} (deleted for good {} days after; `o2cloud trash` lists it)",
            format_size(space.softdeleted),
            minutes / (60 * 24)
        ),
        None => println!("Trash:  {}", format_size(space.softdeleted)),
    }
    Ok(())
}

/// Find exactly one file by path (`/docs/a.txt`) or by bare name
/// (`a.txt`, searched across all folders). Errors if nothing matches, or
/// if a bare name matches several files — deleting an arbitrary one of
/// them would be a guess.
pub(super) fn find_file<'a>(
    target: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    media: &'a [crate::api::MediaItem],
) -> Result<&'a crate::api::MediaItem, O2Error> {
    let not_found = || {
        O2Error::NotFound(format!(
            "'{}'. Use a numeric ID, a folder path, or a file path.",
            target
        ))
    };

    let (folder, name) = match target.rsplit_once('/') {
        Some((dir, name)) => {
            let dir = if dir.is_empty() { "/" } else { dir };
            let folder_id = resolve_target(Some(dir.to_string()), folders, folder_name)
                .map_err(|_| not_found())?;
            (Some(folder_id), name)
        }
        None => (None, target),
    };
    let in_place = |m: &&crate::api::MediaItem| folder.is_none() || m.folderid == folder;
    let mut matches: Vec<&crate::api::MediaItem> = media
        .iter()
        .filter(in_place)
        .filter(|m| m.name.as_deref() == Some(name))
        .collect();
    // Else the name with its accents encoded otherwise (a path pasted
    // from macOS, #84); more than one is ambiguous, as below.
    if matches.is_empty() {
        let key = crate::util::match_key(name);
        matches = media
            .iter()
            .filter(in_place)
            .filter(|m| m.name.as_deref().map(crate::util::match_key) == Some(key.clone()))
            .collect();
    }

    match matches.as_slice() {
        [] => Err(not_found()),
        [item] => Ok(item),
        many => {
            let listing: Vec<String> = many
                .iter()
                .map(|m| format!("  {:<12}  {}", m.id, file_path(m, folders, folder_name)))
                .collect();
            Err(O2Error::Ambiguous(format!(
                "'{}' is ambiguous — {} files have that name:\n{}\nUse the ID or the full path.",
                target,
                many.len(),
                listing.join("\n")
            )))
        }
    }
}

/// The account's root folder (`/`). Deleting it would trash everything.
pub(super) fn is_root_folder(folder_id: u64, folders: &[crate::api::FolderEntry]) -> bool {
    folders.iter().any(|f| f.id == folder_id && f.name == "/")
}

/// Guard, confirm, then delete a folder.
#[allow(clippy::too_many_arguments)]
pub(super) async fn delete_folder_checked(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    media: &[crate::api::MediaItem],
    recursive: bool,
    assume_yes: bool,
    done: &mut Trashed,
) -> Result<(), O2Error> {
    if is_root_folder(folder_id, folders) {
        return Err(O2Error::Invalid(
            "refusing to delete the root folder".into(),
        ));
    }
    let path = resolve_path(folder_id, folder_name, folders);
    if !confirm_recursive_delete(folder_id, &path, folders, media, recursive, assume_yes)? {
        return Err(O2Error::Cancelled);
    }
    delete_folder_counting(client, auth, folder_id, folders, media, recursive, done).await
}

/// Count all files and subfolders nested (at any depth) under `folder_id`.
pub(super) fn count_recursive(
    folder_id: u64,
    folders: &[crate::api::FolderEntry],
    media: &[crate::api::MediaItem],
) -> (usize, usize) {
    let mut files = media
        .iter()
        .filter(|m| m.folderid == Some(folder_id))
        .count();
    let mut dirs = 0usize;
    for child in folders.iter().filter(|f| f.parentid == folder_id) {
        dirs += 1;
        let (child_files, child_dirs) = count_recursive(child.id, folders, media);
        files += child_files;
        dirs += child_dirs;
    }
    (files, dirs)
}

/// For a recursive delete with non-empty contents, ask the user to
/// confirm before anything is destroyed. Returns `Ok(true)` if the
/// delete should proceed. Non-recursive deletes and empty folders
/// always proceed without prompting.
pub(super) fn confirm_recursive_delete(
    folder_id: u64,
    path: &str,
    folders: &[crate::api::FolderEntry],
    media: &[crate::api::MediaItem],
    recursive: bool,
    assume_yes: bool,
) -> Result<bool, O2Error> {
    if !recursive || assume_yes {
        return Ok(true);
    }
    let (files, dirs) = count_recursive(folder_id, folders, media);
    if files == 0 && dirs == 0 {
        return Ok(true);
    }

    // Someone to ask: stdin and stderr, where the question goes, both
    // terminals (with stderr in a file, the question wouldn't be seen and
    // the run would wait for an answer).
    if !super::can_ask() {
        return Err(O2Error::Invalid(format!(
            "refusing to delete {}/ ({} file(s), {} subfolder(s)) without a TTY; \
                 re-run with --yes (-y) to confirm non-interactively",
            path, files, dirs
        )));
    }

    eprint!(
        "⚠ This will move {}/ and its {} file(s) and {} subfolder(s) to the trash. Continue? [y/N] ",
        path, files, dirs
    );
    let mut input = String::new();
    std::io::stdin()
        .read_line(&mut input)
        .map_err(O2Error::Io)?;
    Ok(input.trim().eq_ignore_ascii_case("y"))
}

/// What a delete moved to the trash so far: when it fails halfway, what
/// was done is said rather than "nothing".
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(super) struct Trashed {
    pub files: usize,
    pub folders: usize,
}

pub(super) async fn delete_folder(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    folders: &[crate::api::FolderEntry],
    media: &[crate::api::MediaItem],
    recursive: bool,
) -> Result<(), O2Error> {
    delete_folder_counting(
        client,
        auth,
        folder_id,
        folders,
        media,
        recursive,
        &mut Trashed::default(),
    )
    .await
}

/// `delete_folder`, adding to `done` what goes to the trash as it goes.
pub(super) async fn delete_folder_counting(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    folders: &[crate::api::FolderEntry],
    media: &[crate::api::MediaItem],
    recursive: bool,
    done: &mut Trashed,
) -> Result<(), O2Error> {
    let name = folders
        .iter()
        .find(|f| f.id == folder_id)
        .map(|f| f.name.as_str())
        .unwrap_or("?");

    // Count contents
    let file_count = media
        .iter()
        .filter(|m| m.folderid == Some(folder_id))
        .count();
    let child_dirs: Vec<_> = folders.iter().filter(|f| f.parentid == folder_id).collect();

    if !recursive && (!child_dirs.is_empty() || file_count > 0) {
        return Err(O2Error::Invalid(format!(
            "{}/ contains {} files and {} subfolders; use --recursive (-r) \
                 to delete the folder and all its contents",
            name,
            file_count,
            child_dirs.len()
        )));
    }

    // Recursively delete child folders
    for child in &child_dirs {
        Box::pin(delete_folder_counting(
            client, auth, child.id, folders, media, true, done,
        ))
        .await?;
    }

    let files: Vec<u64> = media
        .iter()
        .filter(|m| m.folderid == Some(folder_id))
        .map(|m| m.id)
        .collect();
    delete_files_batched(client, auth, &files).await?;
    done.files += files.len();

    // Delete the folder itself
    client.delete_folder(folder_id, auth).await?;
    done.folders += 1;
    crate::info!("✓ Deleted folder {}/ (id:{})", name, folder_id);
    Ok(())
}

/// Whether `err` is a SAPI error with the given code (e.g. `MED-1025`),
/// in a 200's error envelope or a 4xx's: the code means the same.
pub(super) fn is_sapi_code(err: &O2Error, code: &str) -> bool {
    err.sapi_code() == Some(code)
}

/// Soft-delete files in batches. The server caps the number of IDs per
/// request but doesn't say what the cap is: a batch over it fails with
/// MED-1025, so halve the batch and retry.
pub(super) async fn delete_files_batched(
    client: &O2Client,
    auth: &AuthConfig,
    ids: &[u64],
) -> Result<(), O2Error> {
    let mut batch = 1000;
    let mut rest = ids;
    while !rest.is_empty() {
        let chunk = &rest[..batch.min(rest.len())];
        match client.delete_files(chunk, auth).await {
            Ok(()) => {}
            Err(e) if is_sapi_code(&e, "MED-1025") && chunk.len() > 1 => {
                batch = chunk.len() / 2;
                continue;
            }
            Err(e) if is_sapi_code(&e, "MED-1022") => {
                delete_files_skipping_trashed(client, auth, chunk).await?
            }
            Err(e) => return Err(e),
        }
        rest = &rest[chunk.len()..];
    }
    Ok(())
}

/// Delete a batch the server rejected with MED-1022 ("File already soft
/// deleted"): one trashed file fails the whole request, so split the
/// batch until the trashed files are isolated, and skip them.
pub(super) async fn delete_files_skipping_trashed(
    client: &O2Client,
    auth: &AuthConfig,
    ids: &[u64],
) -> Result<(), O2Error> {
    if ids.len() <= 1 {
        return Ok(());
    }
    let (left, right) = ids.split_at(ids.len() / 2);
    for half in [left, right] {
        match client.delete_files(half, auth).await {
            Ok(()) => {}
            Err(e) if is_sapi_code(&e, "MED-1022") => {
                Box::pin(delete_files_skipping_trashed(client, auth, half)).await?
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Soft-delete a file by media ID (move to trash).
pub(super) async fn delete_file(
    client: &O2Client,
    auth: &AuthConfig,
    item: &crate::api::MediaItem,
) -> Result<(), O2Error> {
    let media_id = item.id;
    let name = item.name.as_deref().unwrap_or("?");

    crate::info!("→ Deleting {} ({})...", name, media_id);
    client.delete_files(&[media_id], auth).await?;
    crate::info!("✓ Deleted {} ({})", name, media_id);
    Ok(())
}
