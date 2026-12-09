use super::*;

// ------------------------------------------------------------------
// Recursive Directory Upload
// ------------------------------------------------------------------

/// Upload a local directory recursively.  The directory is recreated as a
/// folder of the same name inside the target (reusing it if it exists),
/// with matching subfolders, then all files are uploaded, `opts.jobs` at
/// a time. With `extensions` (see `normalize_extensions`), only files
/// with one of them, and only the subfolders that hold some.
/// `mirror`: with `--delete`, the most files and folders it may move to
/// the trash, and whether `--delete-max` said so (see `mirror`).
#[allow(clippy::too_many_arguments)]
pub async fn upload_dir(
    client: &O2Client,
    auth: &AuthConfig,
    local_dir: &Path,
    parent_folder_id: Option<u64>,
    opts: &UploadOptions,
    extensions: &[String],
    mirror: Option<(usize, bool)>,
) -> Result<(), O2Error> {
    use futures_util::StreamExt;

    // The folder list, asked for once: for the target and to find the
    // folders that already exist.
    let existing_folders = client.get_all_folders(auth).await?;
    let root_parent = match parent_folder_id {
        Some(id) => id,
        None => existing_folders
            .iter()
            .find(|f| f.name == "/")
            .map(|f| f.id)
            .ok_or_else(|| O2Error::NotFound("Root folder not found".into()))?,
    };

    // Collect all files and directories to upload, skipping hidden and
    // system entries (see `is_skipped_name`).
    // The walk is synchronous filesystem work, so keep it off the runtime.
    let dir = local_dir.to_path_buf();
    let wanted = extensions.to_vec();
    let (entries, skipped_entries, total_size, largest_file, stats) =
        spawn_blocking_io(move || {
            let mut entries: Vec<(PathBuf, bool)> = Vec::new(); // (path, is_dir)
            let mut skipped_entries = 0u32;
            walk_dir(&dir, &mut entries, &mut skipped_entries)?;
            if !wanted.is_empty() {
                keep_extensions(&mut entries, &dir, &wanted);
            }
            // One stat per file, on the walk's list: the disk isn't walked
            // again for the total (slow on a network share, #71).
            let stats = local_stats(&entries);
            let largest_file = stats.values().map(|s| s.0).max().unwrap_or(0);
            let total_size = stats.values().map(|s| s.0).sum();
            Ok((entries, skipped_entries, total_size, largest_file, stats))
        })
        .await?;
    let mut cloud_files: Vec<mirror::CloudFile> = Vec::new();
    let (existing, mdates) = if needs_listing(opts, largest_file) || mirror.is_some() {
        // Uploads of the last minute may not be listed yet: wait for
        // them rather than upload them again as `name (1)`.
        let (media, unsettled) = client.get_all_media_settled(auth, SETTLE_WAIT).await?;
        if mirror.is_some() {
            // What is deleted is decided on the server's own listing, not
            // the local cache.
            // The cloud folder mirrored (see below): the one named after
            // the directory, or for a drive or share the target itself.
            let mirror_target = match local_dir
                .canonicalize()
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            {
                Some(name) => find_folder(&existing_folders, &name, root_parent),
                None => Some(root_parent),
            };
            let fresh = match mirror_target {
                Some(top) => {
                    listing_for_mirror(client, auth, &existing_folders, top, &media).await?
                }
                // Not in the cloud yet: nothing there to delete.
                None => Vec::new(),
            };
            cloud_files = cloud_files_of(&fresh, &existing_folders);
        }
        if unsettled > 0 {
            crate::warn!(
                "⚠ {} file(s) uploaded moments ago still aren't listed; if any of them \
                 is in this folder it may be uploaded again as `name (1)`",
                unsettled
            );
        }
        let mdates: HashMap<u64, u64> = media
            .iter()
            .filter_map(|m| m.modificationdate.map(|d| (m.id, d)))
            .collect();
        (existing_files(&media), mdates)
    } else {
        (ExistingFiles::new(), HashMap::new())
    };

    // Count files for progress
    let file_count = entries.iter().filter(|(_, is_dir)| !is_dir).count();
    let only = extensions
        .iter()
        .map(|e| format!(".{}", e))
        .collect::<Vec<_>>()
        .join(", ");
    if !extensions.is_empty() && file_count == 0 {
        return Err(O2Error::NotFound(format!(
            "no {} files in {}",
            only,
            local_dir.display()
        )));
    }
    // The uploaded directory becomes a folder of the same name inside the
    // target (like `cp -r`); `canonicalize` gives `.`/`..` their real name.
    // A directory with no name of its own is a root: `/`, a drive (`D:\`)
    // or a network share (`\\NAS\share`); its contents go straight into
    // the target. (One whose path can't be resolved has none either, but
    // isn't known to be a root.)
    let canonical = local_dir.canonicalize();
    let is_root = canonical.as_ref().is_ok_and(|p| p.file_name().is_none());
    let top_name = canonical
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    // O2 Cloud's limits on names and depth: what doesn't fit is reported
    // and left out, rather than failing the whole upload halfway.
    let top_level = folder_level(root_parent, &existing_folders) + usize::from(top_name.is_some());
    if let Some(name) = &top_name {
        if let Some(problem) = crate::api::folder_name_problem(name) {
            return Err(O2Error::Invalid(format!(
                "can't upload {}: {}",
                name, problem
            )));
        }
        if top_level > crate::api::MAX_FOLDER_LEVEL {
            return Err(O2Error::Invalid(format!(
                "can't upload {} there: {cloud} allows at most {} levels of folders below the root",
                name,
                crate::api::MAX_FOLDER_LEVEL,
                cloud = crate::service::name()
            )));
        }
    }
    let mut entries = entries;
    let rejected = keep_within_o2_limits(&mut entries, local_dir, top_level);
    for (path, is_dir, reason) in &rejected {
        if *is_dir {
            crate::warn!(
                "  ⚠ Skipping {}/ and what's in it: {}",
                local_path_in(local_dir, path),
                reason
            );
        } else if reason.starts_with("the name") || reason.contains("under the same name as") {
            crate::warn!(
                "  ⚠ Skipping {}: {}",
                local_path_in(local_dir, path),
                reason
            );
        }
    }
    let file_count = entries.iter().filter(|(_, is_dir)| !is_dir).count();
    renamed_by_o2_warnings(local_dir, &entries, opts.part_size);

    // --delete: what the cloud folder has that the directory doesn't,
    // worked out before anything is uploaded, so a plan beyond the limit
    // stops the run with nothing changed.
    let mut mirror_top: Option<u64> = None;
    // Why --delete won't delete this time, if found before uploading
    // (uploads still go: a backup keeps working).
    let mut mirror_withheld: Option<String> = None;
    // A root is mirrored into the target folder itself (where its
    // contents go): the half limit then applies however few files.
    let into_target = match (mirror, &top_name) {
        (Some(_), None) => {
            mirror_into_target(
                local_dir,
                is_root,
                is_root_folder(root_parent, &existing_folders),
            )
            .map_err(O2Error::Invalid)?;
            true
        }
        _ => false,
    };
    let limit_floor = if into_target { 0 } else { 20 };
    let plan: mirror::Plan = match (mirror, &top_name) {
        (None, _) => mirror::Plan::default(),
        (Some(_), None) if file_count == 0 => {
            return Err(O2Error::Invalid(format!(
                "{} has no files to upload: with --delete that would empty the cloud folder. \
                 Is it the right directory (a disk or share not mounted)?",
                local_dir.display()
            )))
        }
        (Some((_, explicit)), None) => {
            // Mirroring into a folder of the user's choosing, not one named
            // after the directory: one that holds nothing the directory
            // holds is most likely the wrong one.
            // Not lifted by --delete-max: a script that always passes it
            // would otherwise empty a wrong folder up to its limit.
            let _ = explicit;
            if !target_holds_its_copy(
                local_dir,
                &entries,
                root_parent,
                &existing_folders,
                &cloud_files,
            ) {
                return Err(O2Error::Invalid(format!(
                    "--delete: {} has no name of its own, so it is mirrored into the --folder \
                     given, and nothing in that folder has a name it has: is it the right \
                     folder? Give the folder its copy is in, or an empty one",
                    local_dir.display()
                )));
            }
            crate::warn!(
                "  ⚠ --delete: {} has no name of its own (a drive or a network share), so it is \
                 mirrored into the --folder given: what that folder has and it doesn't goes to \
                 the trash",
                local_dir.display()
            );
            mirror_top = Some(root_parent);
            let left_out: Vec<(PathBuf, bool)> =
                rejected.iter().map(|(p, d, _)| (p.clone(), *d)).collect();
            match mirror::plan(
                local_dir,
                &entries,
                &left_out,
                root_parent,
                &existing_folders,
                &cloud_files,
            ) {
                Ok(plan) => plan,
                Err(why) => {
                    mirror_withheld = Some(format!("nothing moved to the trash: {}", why));
                    mirror::Plan::default()
                }
            }
        }
        (Some(_), Some(name)) if crate::util::o2_renamed(name, true).is_some() => {
            return Err(O2Error::Invalid(format!(
                "--delete: {cloud} would store {} as {}, so it would never find its copy; \
                 rename the folder to {} first",
                name,
                crate::util::o2_renamed(name, true).unwrap_or_default(),
                crate::util::o2_steady_name(name, true).unwrap_or_default(),
                cloud = crate::service::name()
            )))
        }
        (Some(_), Some(name)) if crate::util::o2_name(name) != name.as_str() => {
            return Err(O2Error::Invalid(format!(
                "--delete: {cloud} would store {} without its emoji, so it could match \
                 another folder; rename it first",
                name,
                cloud = crate::service::name()
            )))
        }
        (Some(_), Some(_)) if file_count == 0 => {
            return Err(O2Error::Invalid(format!(
                "{} has no files to upload: with --delete that would empty its cloud folder. \
                 Is it the right directory (a disk not mounted)?",
                local_dir.display()
            )))
        }
        (Some(_), Some(name)) => match find_folder(&existing_folders, name, root_parent) {
            // Not in the cloud yet: nothing there to delete.
            None => mirror::Plan::default(),
            Some(top) => {
                mirror_top = Some(top);
                let left_out: Vec<(PathBuf, bool)> =
                    rejected.iter().map(|(p, d, _)| (p.clone(), *d)).collect();
                match mirror::plan(
                    local_dir,
                    &entries,
                    &left_out,
                    top,
                    &existing_folders,
                    &cloud_files,
                ) {
                    Ok(plan) => plan,
                    Err(why) => {
                        mirror_withheld = Some(format!("nothing moved to the trash: {}", why));
                        mirror::Plan::default()
                    }
                }
            }
        },
    };
    for note in &plan.kept {
        crate::warn!("  ⚠ --delete: {}", note);
    }
    for path in &plan.kept_renamed {
        crate::warn!(
            "  ⚠ --delete: {}: kept, {cloud}'s copy of a local one whose name it changes",
            path,
            cloud = crate::service::name()
        );
    }
    if !plan.kept_renamed.is_empty() {
        crate::warn!(
            "  ⚠ --delete: those {} are kept as first uploaded: changes to the local ones don't \
             reach them until they're renamed (`o2cloud fix --apply`)",
            plan.kept_renamed.len()
        );
    }
    // Where the change log stands now: before deleting, what was added
    // since (from the web, another device) and isn't listed yet is known.
    let change_cursor = match (mirror_top, opts.dry_run) {
        (Some(_), false) if !plan.deletions.is_empty() => Some(client.change_cursor(auth).await?),
        _ => None,
    };
    // Files, counting those inside folders; and folders.
    let to_delete: usize = plan.deletions.iter().map(|d| d.files).sum();
    let folders_to_delete: usize = plan.deletions.iter().map(|d| d.folders).sum();
    if let Some((max, explicit)) = mirror {
        if let Some(message) = mirror_limit(&plan, max, explicit, limit_floor) {
            if !opts.dry_run {
                return Err(O2Error::Invalid(message));
            }
            crate::warn!("⚠ {}", message);
        }
    }
    // Local names that differ from a sibling's only in how their accents
    // are encoded: matched and uploaded as they are (see `accent_twins`).
    let twins = accent_twins(&entries);
    // O2 Cloud's folder limit: an upload that needs more folders than the
    // account has room for would stop at the last one it could create.
    // The trash counts too (only the folders it lists are known: what is
    // inside them counts as well, so this can only say too few).
    let new_folders = folders_to_create(
        local_dir,
        &entries,
        top_name.as_deref(),
        &existing_folders,
        root_parent,
        &twins,
    );
    if new_folders > 0 {
        let live = existing_folders.iter().filter(|f| f.name != "/").count();
        // Only as much of the trash as could make the difference.
        let room = crate::api::MAX_FOLDERS.saturating_sub(live + new_folders);
        let trashed = if live + new_folders > crate::api::MAX_FOLDERS {
            0
        } else {
            client
                .trash_folders_at_least(room + 1, auth)
                .await
                .unwrap_or(0)
        };
        if let Some(problem) = folder_limit_problem(live, trashed, new_folders) {
            if !opts.dry_run {
                return Err(O2Error::Invalid(problem));
            }
            crate::warn!("⚠ {}", problem);
        }
    }
    // --delete also takes the extra copies of a file there more than once
    // under its name; not when it holds back (two local names O2 Cloud
    // keeps as one would make the copies of one look like the other's).
    let with_delete = UploadOptions {
        trash_duplicates: mirror.is_some() && mirror_withheld.is_none(),
        ..opts.clone()
    };
    let opts = &with_delete;

    crate::output::start(Some(file_count as u64), Some(total_size));
    // The cloud folder that stands for `local_dir`, for the items' `path`.
    let cloud_dir = {
        let names: HashMap<u64, String> = existing_folders
            .iter()
            .map(|f| (f.id, f.name.clone()))
            .collect();
        let target = resolve_path(root_parent, &names, &existing_folders);
        match &top_name {
            Some(top) => join_path(&target, &crate::util::composed(top)),
            None => target,
        }
    };
    let cloud_dir = cloud_dir.as_str();
    crate::info!(
        "→ {} {} ({}) — {} files, {} dirs{}...",
        if opts.dry_run {
            "Checking (dry run)"
        } else {
            "Uploading"
        },
        local_dir.display(),
        format_size(total_size),
        file_count,
        entries.iter().filter(|(_, is_dir)| *is_dir).count() - 1, // -1 for root
        if extensions.is_empty() {
            String::new()
        } else {
            format!(" (only {})", only)
        },
    );

    // Map: local dir path → o2 folder id. The uploaded directory itself
    // becomes a folder of the same name inside the target (like `cp -r`);
    // `canonicalize` gives `.`/`..` their real name.
    // With --dry-run nothing is created: a folder that doesn't exist yet
    // is `None`, and everything in it is new.
    let mut folder_map: HashMap<PathBuf, Option<u64>> = HashMap::new();
    let top_id = match top_name {
        Some(name) if opts.dry_run => find_folder(&existing_folders, &name, root_parent),
        Some(name) => {
            Some(ensure_folder(client, auth, &existing_folders, &name, root_parent, false).await?)
        }
        // A root (`/`, a drive, a network share) has no name: its
        // contents go straight into the target.
        None => Some(root_parent),
    };
    folder_map.insert(local_dir.to_path_buf(), top_id);

    // Create folders first, a level at a time (each folder's parent is
    // in the level before), the folders of one level `FOLDERS_AT_ONCE` at
    // a time: a backup can have tens of thousands (discussion #76).
    let mut levels: std::collections::BTreeMap<usize, Vec<&PathBuf>> = Default::default();
    for (dir_path, is_dir) in &entries {
        if *is_dir && dir_path != local_dir {
            levels
                .entry(dir_path.components().count())
                .or_default()
                .push(dir_path);
        }
    }
    for (_, mut level) in levels {
        level.sort();
        if opts.dry_run {
            for dir_path in level {
                let parent_o2 = folder_map
                    .get(dir_path.parent().unwrap())
                    .copied()
                    .unwrap_or(top_id);
                let name = dir_path.file_name().unwrap().to_string_lossy().into_owned();
                let folder_id = parent_o2.and_then(|p| {
                    find_folder_entry(&existing_folders, &name, p, twins.contains(dir_path))
                        .map(|f| f.id)
                });
                folder_map.insert(dir_path.clone(), folder_id);
            }
            continue;
        }
        let folder_map_now = &folder_map;
        let (existing_folders, twins) = (&existing_folders, &twins);
        // The first error stops the level: those not started yet aren't
        // sent (`None`), and the run ends with that error.
        let mut made = futures_util::stream::iter(level)
            .map(|dir_path| async move {
                let parent_o2 = folder_map_now
                    .get(dir_path.parent().unwrap())
                    .copied()
                    .unwrap_or(top_id);
                let name = dir_path.file_name().unwrap().to_string_lossy().into_owned();
                let parent = parent_o2.unwrap_or(root_parent);
                let exact = twins.contains(dir_path);
                let id = ensure_folder(client, auth, existing_folders, &name, parent, exact).await;
                (dir_path.clone(), id)
            })
            .buffer_unordered(FOLDERS_AT_ONCE);
        let mut ids = Vec::new();
        while let Some((dir_path, id)) = made.next().await {
            ids.push((dir_path, id?));
        }
        drop(made);
        for (dir_path, id) in ids {
            folder_map.insert(dir_path, Some(id));
        }
    }

    // Upload files, `opts.jobs` at a time.
    let files: Vec<(usize, &PathBuf, Option<u64>)> = entries
        .iter()
        .filter(|(_, is_dir)| !is_dir)
        .enumerate()
        .map(|(i, (file_path, _))| {
            let parent_local = file_path.parent().unwrap();
            let parent_o2 = folder_map.get(parent_local).copied().unwrap_or(top_id);
            (i, file_path, parent_o2)
        })
        .collect();
    let (existing, mdates, twins) = (&existing, &mdates, &twins);
    // The local files of each folder, by name (see `decide`).
    let mut local_names: HashMap<&Path, HashSet<String>> = HashMap::new();
    for (path, is_dir) in &entries {
        if let (false, Some(parent), Some(name)) = (*is_dir, path.parent(), path.file_name()) {
            local_names
                .entry(parent)
                .or_default()
                .insert(crate::util::match_key(&name.to_string_lossy()));
        }
    }
    let local_names = &local_names;
    // At a terminal, ask about each file the cloud has with another size
    // before uploading anything, so the run can then go on by itself.
    let mut answers: HashMap<usize, OnConflict> = HashMap::new();
    if opts.on_conflict == OnConflict::Ask && opts.skip_existing && !opts.dry_run {
        let mut for_all: Option<OnConflict> = None;
        for (i, file_path, parent_o2) in &files {
            // As the scan found it, a moment ago.
            let Some(&(len, modified)) = stats.get(*file_path) else {
                continue;
            };
            let name = file_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name = existing.spelling(*parent_o2, &name, twins.contains(*file_path));
            if is_empty_image(&name, len) {
                continue;
            }
            let local_ms = modified.map(mtime_ms).unwrap_or(0);
            let none = HashSet::new();
            let siblings = file_path
                .parent()
                .and_then(|p| local_names.get(p))
                .unwrap_or(&none);
            let decision = decide(
                &name, len, local_ms, *parent_o2, existing, mdates, siblings, opts,
            );
            let Decision::Differs { cloud, size, .. } = decision else {
                continue;
            };
            let answer = match for_all {
                Some(policy) => policy,
                None => {
                    let cloud_ms = cloud.first().and_then(|id| mdates.get(id).copied());
                    let local = local_path_in(local_dir, file_path);
                    match ask_conflict(&local, len, local_ms, size, cloud_ms) {
                        Answer::Once(policy) => policy,
                        Answer::All(policy) => {
                            for_all = Some(policy);
                            policy
                        }
                        Answer::Quit => return Err(O2Error::Cancelled),
                    }
                }
            };
            answers.insert(*i, answer);
        }
    }
    let answers = &answers;
    // Set when the session expires: the files not started yet are left
    // alone rather than each failing the same way.
    let expired = std::sync::atomic::AtomicBool::new(false);
    let expired = &expired;
    let bar = crate::ui::start(
        "Uploading",
        if opts.dry_run { 0 } else { file_count as u64 },
        total_size,
    );
    // What was uploaded or updated is listed as it happens on a run that
    // mirrors; with `-v` otherwise.
    let changes_by_default = opts.update;
    let mut results: Vec<(usize, serde_json::Value, Result<FileOutcome, O2Error>)> =
        futures_util::stream::iter(files)
            .map(|(i, file_path, parent_o2)| {
                let key = serde_json::json!({ "rel": local_path_in(local_dir, file_path) });
                crate::events::track(key, 0, async move {
                    let name = file_path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    // The cloud's name for it (#84); output keeps the local
                    // one, as before.
                    let local_name = name.clone();
                    let name = existing.spelling(parent_o2, &name, twins.contains(file_path));
                    if expired.load(std::sync::atomic::Ordering::Relaxed) {
                        let result = serde_json::json!({
                            "local": local_path_in(local_dir, file_path),
                            "name": local_name,
                            "folderid": parent_o2,
                        });
                        return (i, result, Err(O2Error::SessionExpired));
                    }
                    let file_meta = tokio::fs::metadata(file_path).await.ok();
                    let file_meta_ok = file_meta.is_some();
                    let size = file_meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    let modified = file_meta.and_then(|m| m.modified().ok());
                    crate::events::set_size(size);

                    if !opts.dry_run {
                        crate::detail!(
                            "  [{}/{}] 📄 {} ({})",
                            i + 1,
                            file_count,
                            local_path_in(local_dir, file_path),
                            format_size(size)
                        );
                    }

                    let mut result = serde_json::json!({
                        "local": local_path_in(local_dir, file_path),
                        "name": local_name,
                        "folderid": parent_o2,
                        "size": size,
                    });
                    if file_meta_ok && is_empty_image(&name, size) {
                        crate::detail!(
                            "  ∅ {} is empty: skipped ({cloud} rejects empty images)",
                            local_path_in(local_dir, file_path), cloud = crate::service::name());
                        result["empty"] = true.into();
                        if opts.dry_run {
                            result["dry_run"] = true.into();
                        }
                        let empty = Uploaded {
                            ids: Vec::new(),
                            parts: 0,
                            skipped: 0,
                            empty: true,
                            sent: Vec::new(),
                            trashed: Vec::new(),
                            duplicates: Vec::new(),
                        };
                        return (i, result, Ok(FileOutcome::Uploaded(empty)));
                    }
                    // What was answered for this file, if asked.
                    let policy = answers.get(&i).copied().unwrap_or(opts.on_conflict);
                    let file_opts = UploadOptions {
                        on_conflict: policy,
                        ..opts.clone()
                    };
                    let opts = &file_opts;
                    let local_ms = modified.map(mtime_ms).unwrap_or(0);
                    let decision = (opts.skip_existing || opts.dry_run).then(|| {
                        let siblings = file_path.parent().and_then(|p| local_names.get(p));
                        let none = HashSet::new();
                        let siblings = siblings.unwrap_or(&none);
                        decide(
                            &name, size, local_ms, parent_o2, existing, mdates, siblings, opts,
                        )
                    });
                    let local = local_path_in(local_dir, file_path);
                    if crate::log::enabled(crate::log::Level::Debug) {
                        let (label, cloud) = match &decision {
                            Some(Decision::Changed { old }) => ("update", old.clone()),
                            Some(Decision::Older { cloud }) => ("older", cloud.clone()),
                            Some(Decision::Differs { cloud, .. }) => ("differs", cloud.clone()),
                            Some(d) => (d.label(), Vec::new()),
                            None => ("upload", Vec::new()),
                        };
                        let cloud_ms: Vec<Option<u64>> =
                            cloud.iter().map(|id| mdates.get(id).copied()).collect();
                        crate::log::debug(
                            "decide",
                            label,
                            serde_json::json!({
                                "local": local, "size": size, "local_ms": local_ms,
                                "folder": parent_o2, "cloud": cloud, "cloud_ms": cloud_ms,
                                "policy": format!("{:?}", policy).to_lowercase(),
                            }),
                        );
                    }
                    if let (true, Some(decision)) = (opts.dry_run, &decision) {
                        match &decision {
                            Decision::New => say_change(opts.update, &format!("  + {}", local)),
                            Decision::Changed { .. } => {
                                // Only with --update or --on-conflict overwrite:
                                // a replacement is always said.
                                crate::info!("  ↻ {} (changed locally)", local)
                            }
                            Decision::Resume => {
                                say_change(opts.update, &format!("  … {} (parts missing)", local))
                            }
                            Decision::Differs { .. } if policy == OnConflict::Skip => {
                                crate::detail!(
                                    "  ≠ {} (another size than in the cloud: left alone)",
                                    local
                                )
                            }
                            // As the real run warns of it.
                            Decision::Differs { .. } => crate::info!(
                                "  ≠ {} (another size than in the cloud: a conflict, see \
                                 --on-conflict)",
                                local
                            ),
                            Decision::Unchanged => crate::detail!("  = {} (already there)", local),
                            Decision::Older { .. } => {
                                crate::detail!("  = {} (older locally: left alone)", local)
                            }
                        }
                        result["action"] = decision.label().into();
                        result["dry_run"] = true.into();
                        // A resumed file's parts that are there twice:
                        // the extra copies the real run moves to the trash.
                        if let (Decision::Resume | Decision::Unchanged, Some(folder)) =
                            (decision, parent_o2)
                        {
                            let pieces = upload_pieces(&name, size, opts.part_size);
                            // A file there more than once under its name,
                            // all alike (see `extra_file_copies`).
                            if pieces.as_ref().is_ok_and(|p| p.len() == 1)
                                && matches!(decision, Decision::Unchanged)
                            {
                                let local = modified.map(mtime_ms);
                                let extra =
                                    extra_file_copies(&name, folder, size, local, existing);
                                if !extra.is_empty() {
                                    let ids = extra
                                        .iter()
                                        .map(u64::to_string)
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    crate::detail!(
                                        "    (there {} times, all alike: {} the extra copies, \
                                         ids {})",
                                        extra.len() + 1,
                                        if opts.trash_duplicates {
                                            "would trash"
                                        } else {
                                            "--delete would trash"
                                        },
                                        ids
                                    );
                                    result["duplicates"] = extra.into();
                                }
                            }
                            if let Some(pieces) = pieces.as_ref().ok().filter(|p| p.len() > 1) {
                                let extra = extra_part_copies(&name, pieces, folder, existing);
                                if !extra.is_empty() {
                                    crate::detail!(
                                        "    (parts there twice: would trash the extra copies {:?})",
                                        extra
                                    );
                                    result["duplicates"] = extra.into();
                                }
                            }
                        }
                        match decision {
                            Decision::Changed { old } => result["replaces"] = old.clone().into(),
                            // The cloud's copy, as in the real run.
                            Decision::Older { cloud } if cloud.len() > 1 => {
                                result["parts"] = cloud.clone().into()
                            }
                            Decision::Differs {
                                cloud, parts: true, ..
                            } => result["parts"] = cloud.clone().into(),
                            Decision::Older { cloud } | Decision::Differs { cloud, .. }
                                if !cloud.is_empty() =>
                            {
                                result["id"] = cloud[0].into()
                            }
                            _ => {}
                        }
                        let label = match decision {
                            Decision::Differs { .. } if policy != OnConflict::Skip => {
                                result["action"] = "conflict".into();
                                "conflict"
                            }
                            d => d.label(),
                        };
                        return (i, result, Ok(FileOutcome::Planned(label)));
                    }
                    let folder = parent_o2.unwrap_or(root_parent);
                    // A part there more than once, not all of this file:
                    // said as such, with the copies' IDs.
                    let repeated = match (&decision, parent_o2) {
                        (Some(Decision::Differs { .. }), Some(f)) if policy != OnConflict::Skip => {
                            repeated_parts_problem(&name, size, local_ms, f, existing, opts)
                        }
                        _ => None,
                    };
                    let replacing = matches!(decision, Some(Decision::Changed { .. }));
                    let uploaded = match decision {
                        _ if repeated.is_some() => {
                            Err(O2Error::Conflict(repeated.clone().unwrap_or_default()))
                        }
                        Some(Decision::Changed { old }) => {
                            crate::detail!("  ↻ {} changed locally: replacing the cloud's copy…", local);
                            replace_file(
                                client, auth, file_path, &name, size, modified, folder, opts, &old,
                            )
                            .await
                            .map(|up| FileOutcome::Updated(up, old))
                        }
                        Some(Decision::Older { cloud }) => {
                            crate::detail!(
                                "  = {} is older locally than in the cloud: left alone",
                                local
                            );
                            Ok(FileOutcome::Older(cloud))
                        }
                        Some(Decision::Differs { cloud, parts, .. })
                            if policy == OnConflict::Skip =>
                        {
                            crate::detail!(
                                "  ≠ {} has another size than in the cloud: left alone",
                                local
                            );
                            Ok(FileOutcome::Differs(cloud, parts))
                        }
                        Some(Decision::Differs {
                            cloud,
                            parts,
                            size: cloud_size,
                        }) => {
                            crate::warn!(
                                "  ≠ {} has another size than in the cloud ({} there, {} here): \
                             not uploaded",
                                local,
                                format_size(cloud_size),
                                format_size(size)
                            );
                            let cloud_ms = cloud.first().and_then(|id| mdates.get(id).copied());
                            result["modified"] = format_date_iso(Some(local_ms));
                            Ok(FileOutcome::Conflict(cloud, parts, cloud_size, cloud_ms))
                        }
                        _ => upload_local_file(
                            client,
                            auth,
                            file_path,
                            &name,
                            size,
                            modified,
                            folder,
                            existing,
                            opts,
                            &mut Vec::new(),
                            Some(&local),
                        )
                        .await
                        .map(FileOutcome::Uploaded),
                    };
                    match &uploaded {
                        Err(O2Error::SessionExpired) => {
                            if !expired.swap(true, std::sync::atomic::Ordering::Relaxed) {
                                crate::warn!("  ✗ The session expired while uploading {}", local);
                            }
                        }
                        Err(e) => {
                            let e = crate::redact::text(&e.to_string());
                            crate::warn!(
                                "  ⚠ Upload failed for {}{}: {}",
                                local,
                                if replacing { " (replacing the cloud's copy)" } else { "" },
                                e
                            );
                            crate::log::warn(
                                "upload-dir",
                                "file failed",
                                serde_json::json!({ "local": local, "error": e }),
                            );
                        }
                        Ok(_) => {}
                    }
                    // What was sent, whole, in this run.
                    if matches!(
                        &uploaded,
                        Ok(FileOutcome::Updated(..)) | Ok(FileOutcome::Uploaded(_))
                    ) {
                        if let Some(sha) = crate::events::sha256(size) {
                            result["sha256"] = sha.into();
                        }
                    }
                    (i, result, uploaded)
                })
            })
            // Each file, as it finishes, for the progress bar.
            .map(|file| async move {
                let mut done = file.await;
                describe(&mut done.1, &done.2);
                if let Some(line) = change_line(&done.2, done.1["local"].as_str().unwrap_or("?")) {
                    // A replacement is always said (--on-conflict
                    // overwrite does it without --update too).
                    let replaced = matches!(done.2, Ok(FileOutcome::Updated(..)));
                    say_change(changes_by_default || replaced, &line);
                }
                crate::events::emit(
                    "item",
                    upload_item(done.1.clone(), Some(local_dir), Some(cloud_dir)),
                );
                let (_, result, outcome) = &done;
                let moved = match outcome {
                    Ok(FileOutcome::Updated(..)) => true,
                    Ok(FileOutcome::Uploaded(up)) => !up.empty && up.skipped < up.ids.len(),
                    _ => false,
                };
                crate::ui::file_done(result["size"].as_u64().unwrap_or(0), moved);
                // Written already: only its size is kept (for 288k files
                // the entries would take hundreds of MB).
                done.1 = serde_json::json!({ "size": done.1["size"] });
                done
            })
            .buffer_unordered(opts.jobs.max(1))
            .collect()
            .await;
    drop(bar);
    results.sort_by_key(|(i, _, _)| *i);

    // One entry per file for `--json`, failed uploads included.
    let (mut succeeded, mut skipped, mut failed, mut not_done) = (0usize, 0usize, 0usize, 0usize);
    let (mut empty_images, mut updated, mut older, mut differs) = (0usize, 0usize, 0usize, 0usize);
    let mut conflicts = 0usize;
    // What this run put in the cloud, for the next listing (see below).
    let mut uploaded_ids: Vec<crate::cache::CachedItem> = Vec::new();
    // What this run moved to the trash itself (extra copies, replaced
    // files): not changes made by someone else.
    let mut trashed_ids: HashSet<u64> = HashSet::new();
    // Files there more than once under their name, all alike, left so.
    let mut duplicated = 0usize;
    let mut planned: HashMap<&'static str, usize> = HashMap::new();
    let mut bytes = 0u64;
    for (_, result, uploaded) in results {
        {
            match &uploaded {
                Ok(FileOutcome::Uploaded(up)) if up.empty => empty_images += 1,
                Ok(FileOutcome::Uploaded(up)) => {
                    if up.skipped == up.ids.len() {
                        skipped += 1;
                    } else {
                        succeeded += 1;
                        bytes += result["size"].as_u64().unwrap_or(0);
                    }
                    uploaded_ids.extend(up.sent.iter().cloned());
                    trashed_ids.extend(up.trashed.iter().copied());
                    duplicated += usize::from(!up.duplicates.is_empty());
                }
                Ok(FileOutcome::Updated(up, old)) => {
                    updated += 1;
                    bytes += result["size"].as_u64().unwrap_or(0);
                    uploaded_ids.extend(up.sent.iter().cloned());
                    trashed_ids.extend(up.trashed.iter().chain(old).copied());
                }
                Ok(FileOutcome::Older(_)) => older += 1,
                Ok(FileOutcome::Differs(..)) => differs += 1,
                Ok(FileOutcome::Planned(label)) => *planned.entry(label).or_default() += 1,
                Ok(FileOutcome::Conflict(..)) => conflicts += 1,
                Err(O2Error::SessionExpired) => not_done += 1,
                Err(_) => failed += 1,
            }
        }
    }
    let beyond_limits: Vec<serde_json::Value> = rejected
        .iter()
        .filter(|(_, is_dir, _)| !is_dir)
        .map(|(path, _, reason)| {
            let mut entry = serde_json::json!({
                "local": local_path_in(local_dir, path),
                "name": path.file_name().map(|n| n.to_string_lossy().into_owned()),
                "error": O2Error::Invalid(reason.to_string()).item_json(),
                "action": "failed",
            });
            if opts.dry_run {
                entry["dry_run"] = true.into();
            }
            entry
        })
        .collect();
    for entry in &beyond_limits {
        crate::events::emit(
            "item",
            upload_item(entry.clone(), Some(local_dir), Some(cloud_dir)),
        );
    }
    if opts.dry_run {
        for d in &plan.deletions {
            say_change(
                opts.update,
                &format!("  − {}{}", d.path, if d.is_folder { "/" } else { "" }),
            );
            crate::events::emit("item", deletion_entry(d, "deleted", cloud_dir));
        }
        let n = |k| planned.get(k).copied().unwrap_or(0);
        let mut summary = serde_json::json!({
            // Every file it was given, those beyond the limits too.
            "files": file_count + beyond_limits.len(), "uploaded": n("upload"), "updated": n("update"),
            "resumed": n("resume"),
            "skipped": n("unchanged") + n("older") + n("differs") + empty_images,
            "conflict": n("conflict"), "failed": n("failed") + beyond_limits.len(),
            "bytes": serde_json::Value::Null,
            "beyond_limits": beyond_limits.len(), "new_folders": new_folders,
        });
        if mirror.is_some() {
            summary["deleted"] = to_delete.into();
            summary["deleted_folders"] = folders_to_delete.into();
        }
        crate::events::emit("summary", summary);
        crate::info!(
            "Dry run: {} to upload, {} to update, {} to resume, {} unchanged, {} older locally, \
             {}{} empty image(s), {} beyond {cloud}'s limits; nothing was changed.",
            n("upload"),
            n("update"),
            n("resume"),
            n("unchanged"),
            n("older"),
            match (n("differs"), n("conflict")) {
                (0, 0) => String::new(),
                (d, 0) => format!("{} of another size (left alone), ", d),
                (_, c) => format!("{} of another size (conflicts: see --on-conflict), ", c),
            },
            empty_images,
            beyond_limits.len(),
            cloud = crate::service::name()
        );
        if let Some(why) = &mirror_withheld {
            crate::warn!("⚠ --delete: {}", why);
        }
        if mirror.is_some() {
            crate::info!(
                "  --delete would move to the trash {} file(s) and {} folder(s) \
                 the cloud folder has and {} doesn't",
                to_delete,
                folders_to_delete,
                local_dir.display(),
            );
        }
        return Ok(());
    }

    // --delete, once the uploads are done: not if one failed, was a
    // conflict or was left out for O2 Cloud's limits (a renamed folder
    // that didn't go up would lose both copies), nor if the session
    // expired (the run carries on next time). Planned again first, on
    // fresh listings and a fresh look at the directory: only what both
    // plans agree on goes, so nothing changed meanwhile (on the web,
    // locally) is deleted on an old plan. What is held back is said, and
    // makes the run end as partial (exit 6).
    let (mut deleted, mut deleted_folders, mut delete_failed) = (0usize, 0usize, 0usize);
    let mut session_lost = false;
    let mut withheld: Vec<String> = mirror_withheld.into_iter().collect();
    if let (Some((max, explicit)), Some(top)) = (mirror, mirror_top) {
        let left_out = rejected.len();
        if plan.deletions.is_empty() || not_done > 0 {
        } else if failed > 0 || conflicts > 0 || left_out > 0 {
            withheld.push(format!(
                "nothing moved to the trash, as {} file(s) failed to upload, were conflicts or \
                 were left out for {cloud}'s limits; fix those and run again",
                failed + conflicts + left_out,
                cloud = crate::service::name()
            ));
        } else {
            match replan(client, auth, local_dir, top).await {
                Err(O2Error::SessionExpired) => session_lost = true,
                Err(e) => withheld.push(format!(
                    "nothing moved to the trash: couldn't check the account again ({})",
                    e
                )),
                Ok((fresh, folders_now, media_now)) => {
                    let fresh_set: HashSet<&mirror::Deletion> = fresh.deletions.iter().collect();
                    let mut agreed: Vec<&mirror::Deletion> = plan
                        .deletions
                        .iter()
                        .filter(|d| fresh_set.contains(d))
                        .collect();
                    if agreed.len() < plan.deletions.len() {
                        withheld.push(format!(
                            "{} planned deletion(s) changed meanwhile and were kept; run again \
                             to see them",
                            plan.deletions.len() - agreed.len()
                        ));
                    }
                    // What changed in the account since the plan, other
                    // than this run's uploads (the change log knows of an
                    // upload or a move in 2–5 s, listings in up to a
                    // minute: it waits 10 s first). A file changed is not
                    // deleted on what the plan knew of it; and as a new or
                    // moved file could be inside a folder to delete,
                    // folders stay if anything changed.
                    if change_cursor.is_some() && !agreed.is_empty() {
                        if agreed.iter().any(|d| d.is_folder) {
                            crate::detail!(
                                "  … checking the account for changes before deleting folders"
                            );
                            tokio::time::sleep(crate::testing::wait(
                                std::time::Duration::from_secs(10),
                            ))
                            .await;
                        }
                        let ours: HashSet<u64> = uploaded_ids
                            .iter()
                            .map(|u| u.id)
                            .chain(trashed_ids.iter().copied())
                            .collect();
                        let listed: HashSet<u64> = media_now.iter().map(|m| m.id).collect();
                        let cursor = change_cursor.unwrap_or(0);
                        // Since the plan exactly (the cursor is the
                        // server's own time); and, for what isn't listed
                        // yet, from a minute before (an upload just before
                        // the plan can take seconds to reach the log).
                        let since_plan = client.changed_since(cursor, false, auth).await;
                        let around_plan = client.changed_since(cursor, true, auth).await;
                        match (since_plan, around_plan) {
                            (Ok((changed, unknown)), Ok((around, unknown_around))) => {
                                let others: HashSet<u64> = changed
                                    .into_iter()
                                    .filter(|id| !ours.contains(id))
                                    .collect();
                                let unlisted = around
                                    .iter()
                                    .filter(|id| !ours.contains(id) && !listed.contains(id))
                                    .count();
                                let before = agreed.len();
                                agreed.retain(|d| d.is_folder || !others.contains(&d.id));
                                if agreed.len() < before {
                                    withheld.push(format!(
                                        "{} file(s) changed in the account meanwhile and were kept",
                                        before - agreed.len()
                                    ));
                                }
                                let changed_anything =
                                    unknown || unknown_around || !others.is_empty() || unlisted > 0;
                                if changed_anything && agreed.iter().any(|d| d.is_folder) {
                                    agreed.retain(|d| !d.is_folder);
                                    withheld.push(
                                        "folders were kept: files were added, moved or changed \
                                         in the account meanwhile and could be inside them; run \
                                         again when nothing else is changing"
                                            .to_string(),
                                    );
                                }
                            }
                            (Err(O2Error::SessionExpired), _)
                            | (_, Err(O2Error::SessionExpired)) => session_lost = true,
                            (Err(e), _) | (_, Err(e)) => {
                                agreed.retain(|d| !d.is_folder);
                                withheld.push(format!(
                                    "folders were kept: couldn't ask the account what changed ({})",
                                    e
                                ));
                            }
                        }
                    }
                    if let Some(message) = mirror_limit(&fresh, max, explicit, limit_floor) {
                        withheld.push(format!("{}; nothing moved to the trash", message));
                    } else if !session_lost {
                        // Folders first, as `rm -r` does (their files, then
                        // them), then the files, in batches, each said as
                        // it goes.
                        for d in agreed.iter().filter(|d| d.is_folder) {
                            match delete_folder(client, auth, d.id, &folders_now, &media_now, true)
                                .await
                            {
                                Ok(()) => {
                                    deleted += d.files;
                                    deleted_folders += d.folders;
                                    report_deletion(d, cloud_dir, "deleted", None);
                                }
                                Err(O2Error::SessionExpired) => {
                                    session_lost = true;
                                    break;
                                }
                                Err(e) => {
                                    delete_failed += 1;
                                    let e = e.map_message(|e| {
                                        format!(
                                        "{} (some of what it holds may be in the trash already)",
                                        e
                                    )
                                    });
                                    report_deletion(d, cloud_dir, "failed", Some(&e));
                                }
                            }
                        }
                        let files: Vec<&&mirror::Deletion> =
                            agreed.iter().filter(|d| !d.is_folder).collect();
                        for batch in files.chunks(200) {
                            if session_lost {
                                break;
                            }
                            let ids: Vec<u64> = batch.iter().map(|d| d.id).collect();
                            match delete_files_batched(client, auth, &ids).await {
                                Ok(()) => {
                                    deleted += ids.len();
                                    for d in batch {
                                        report_deletion(d, cloud_dir, "deleted", None);
                                    }
                                }
                                Err(O2Error::SessionExpired) => session_lost = true,
                                Err(e) => {
                                    delete_failed += ids.len();
                                    for d in batch {
                                        report_deletion(d, cloud_dir, "failed", Some(&e));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if session_lost {
            withheld
                .push("the session expired before the deletions were done; run again".to_string());
        }
        for why in &withheld {
            crate::warn!("⚠ --delete: {}", why);
        }
    }
    let mut summary = serde_json::json!({
        // A resumed file is `uploaded` here: `resumed` is a dry run's.
        "files": file_count + rejected.iter().filter(|r| !r.1).count(),
        "uploaded": succeeded, "updated": updated,
        "skipped": skipped + older + differs + empty_images, "conflict": conflicts,
        "failed": failed + rejected.iter().filter(|r| !r.1).count(),
        "bytes": bytes, "not_done": not_done,
        "beyond_limits": rejected.iter().filter(|r| !r.1).count(),
        "new_folders": new_folders,
    });
    if mirror.is_some() {
        summary["deleted"] = deleted.into();
        summary["deleted_folders"] = deleted_folders.into();
        summary["delete_failed"] = delete_failed.into();
        summary["delete_withheld"] = withheld.clone().into();
    }
    crate::events::emit("summary", summary);
    crate::log::info(
        "upload-dir",
        "done",
        serde_json::json!({
            "files": file_count, "uploaded": succeeded, "skipped": skipped,
            "updated": updated, "older": older, "differs": differs, "conflicts": conflicts,
            "empty": empty_images, "failed": failed, "beyond_limits": rejected.len(),
            "not_done": not_done, "dry_run": opts.dry_run,
        }),
    );
    // Listings take up to a minute to include new uploads: the next
    // listing asks for these by ID, so a run right after this one (after
    // the session expired, say) doesn't upload them again.
    if duplicated > 0 && !opts.trash_duplicates {
        crate::warn!(
            "  ⚠ {} file(s) are in the cloud folder more than once under their name, all alike \
             (two uploads at the same time can do that, see above); {}",
            duplicated,
            if mirror.is_some() {
                "--delete was held back, so they were left: move the extra copies to the trash \
                 with `o2cloud rm <id>`"
            } else {
                "--update --delete would move the extra copies to the trash, or do it with \
                 `o2cloud rm <id>`"
            }
        );
    }
    crate::cache::note_uploaded(&auth.msisdn, &uploaded_ids);
    let too_big = rejected.iter().filter(|(_, is_dir, _)| !is_dir).count();
    if too_big > 0 {
        crate::warn!(
            "⚠ {} file(s) not uploaded: beyond {cloud}'s limits on names or folder depth",
            too_big,
            cloud = crate::service::name()
        );
    }
    if skipped_entries > 0 {
        crate::info!(
            "  (skipped {} hidden or system files/dirs: .git, .DS_Store, Thumbs.db, etc.)",
            skipped_entries
        );
    }
    if skipped > 0 {
        crate::info!("  ({} file(s) were already uploaded)", skipped);
    }
    if older > 0 {
        crate::info!(
            "  ({} file(s) are older locally than in the cloud; left alone)",
            older
        );
    }
    if conflicts > 0 {
        crate::warn!(
            "⚠ {} file(s) have another size than in the cloud and weren't uploaded; \
             run again with --on-conflict overwrite to replace the cloud's copies, or \
             --on-conflict skip to leave them",
            conflicts
        );
    }
    if differs > 0 {
        crate::info!(
            "  ({} file(s) have another size than in the cloud; left alone. \
             --on-conflict overwrite replaces the cloud's copies)",
            differs
        );
    }
    if updated > 0 {
        crate::info!(
            "↻ Updated {} changed file(s); their old versions are in the trash",
            updated
        );
    }
    if empty_images > 0 {
        crate::info!(
            "  ({} empty image(s) skipped: {cloud} rejects empty .{} files)",
            empty_images,
            REJECTED_IF_EMPTY.join(", ."),
            cloud = crate::service::name()
        );
    }
    if failed > 0 {
        crate::warn!("⚠ {} file(s) failed to upload", failed);
    }
    if deleted + deleted_folders > 0 {
        crate::info!(
            "🗑 Moved {} file(s) and {} folder(s) no longer in {} to {}'s trash",
            deleted,
            deleted_folders,
            local_dir.display(),
            crate::service::current().name()
        );
    }
    if delete_failed > 0 {
        crate::warn!(
            "⚠ {} file(s) or folder(s) couldn't be moved to the trash",
            delete_failed
        );
    }
    crate::info!(
        "{} Uploaded {} file(s) from {}{}",
        if failed + too_big + not_done > 0 {
            "⚠"
        } else {
            "✓"
        },
        succeeded,
        local_dir.display(),
        if updated > 0 {
            format!(", and updated {}", updated)
        } else {
            String::new()
        }
    );
    if not_done > 0 {
        crate::warn!(
            "✗ {} file(s) not uploaded: the session expired. Run the same command \
             again to log in and carry on.",
            not_done
        );
    }
    if not_done > 0 || session_lost {
        return Err(O2Error::SessionExpired);
    }
    let failed = failed + too_big;
    if failed > 0 {
        return Err(O2Error::Partial(format!(
            "{} of {} files failed to upload",
            failed,
            file_count + too_big
        )));
    }
    if conflicts > 0 {
        return Err(O2Error::Conflict(format!(
            "{} file(s) have another size than in the cloud and weren't uploaded",
            conflicts
        )));
    }
    if delete_failed > 0 {
        return Err(O2Error::Partial(format!(
            "{} file(s) or folder(s) couldn't be moved to the trash",
            delete_failed
        )));
    }
    if !withheld.is_empty() {
        return Err(O2Error::Partial(format!(
            "--delete didn't finish: {}",
            withheld.join("; ")
        )));
    }
    Ok(())
}

/// The account's files as `mirror::plan` takes them (those with no
/// folder are in the root).
pub(super) fn cloud_files_of(
    media: &[crate::api::MediaItem],
    folders: &[crate::api::FolderEntry],
) -> Vec<mirror::CloudFile> {
    let root = folders.iter().find(|f| f.name == "/").map(|f| f.id);
    media
        .iter()
        .filter_map(|m| {
            Some(mirror::CloudFile {
                id: m.id,
                folder: m.folderid.or(root)?,
                name: m.name.clone()?,
            })
        })
        .collect()
}

/// Why `plan` is beyond what `--delete` may do: more than `max` files and
/// folders, or, unless `--delete-max` was given (`explicit`), more than
/// half the cloud folder's files.
pub(super) fn mirror_limit(
    plan: &mirror::Plan,
    max: usize,
    explicit: bool,
    floor: usize,
) -> Option<String> {
    let items = plan.items();
    let files: usize = plan.deletions.iter().map(|d| d.files).sum();
    if items > max {
        return Some(format!(
            "--delete would move {} files and folders to the trash, more than {} \
             (--delete-max): check the list with --dry-run -v, and if it is right run again \
             with --delete-max {}",
            items, max, items
        ));
    }
    if !explicit && items > floor && files * 2 > plan.cloud_files {
        return Some(format!(
            "--delete would move {} of the cloud folder's {} files to the trash, more than \
             half: check the list with --dry-run -v, and if it is right run again with \
             --delete-max {}",
            files, plan.cloud_files, items
        ));
    }
    None
}

/// Whether the folder a drive or share is mirrored into (`target`) is
/// empty or holds something with the name of something at the top of the
/// directory: otherwise it is most likely the wrong folder.
pub(super) fn target_holds_its_copy(
    local_dir: &Path,
    entries: &[(PathBuf, bool)],
    target: u64,
    folders: &[crate::api::FolderEntry],
    files: &[mirror::CloudFile],
) -> bool {
    let local_top: HashSet<String> = entries
        .iter()
        .filter(|(p, _)| p.parent() == Some(local_dir))
        .filter_map(|(p, _)| p.file_name())
        .map(|n| crate::util::match_key(&n.to_string_lossy()).to_lowercase())
        .collect();
    let mut cloud_top = folders
        .iter()
        .filter(|f| f.parentid == target && f.id != target)
        .map(|f| crate::util::match_key(&f.name).to_lowercase())
        .chain(
            files
                .iter()
                .filter(|f| f.folder == target)
                .map(|f| crate::util::match_key(&f.name).to_lowercase()),
        )
        .peekable();
    cloud_top.peek().is_none() || cloud_top.any(|n| local_top.contains(&n))
}

/// Whether `--delete` can mirror a directory with no name of its own into
/// the target folder itself: only a root (`/`, a drive, a network share;
/// not one whose path couldn't be resolved), and never into the account's
/// root, which it would empty of everything else (#71).
pub(super) fn mirror_into_target(
    local_dir: &Path,
    is_root: bool,
    target_is_account_root: bool,
) -> Result<(), String> {
    if !is_root {
        return Err(format!(
            "--delete: couldn't tell the name of {}, to mirror it; check that the path exists",
            local_dir.display()
        ));
    }
    if target_is_account_root {
        return Err(format!(
            "--delete: {} has no name of its own (a drive or a network share's root), so its \
             contents go straight into the --folder given, which can't be the account's root \
             with --delete: give the folder to mirror it into, e.g. --folder /Backup",
            local_dir.display()
        ));
    }
    Ok(())
}

/// The files `--delete` plans on first, as the server lists them now (not
/// the cache): only those in `top` and its subfolders, each folder listed by
/// itself, when that takes fewer requests than listing the whole account
/// (`cached`, the cache's listing, says how many files each folder has);
/// the whole account otherwise. Always the whole account for the root:
/// the phone app's photos have no folder and only that listing has them.
pub(super) async fn listing_for_mirror(
    client: &O2Client,
    auth: &AuthConfig,
    folders: &[crate::api::FolderEntry],
    top: u64,
    cached: &[crate::api::MediaItem],
) -> Result<Vec<crate::api::MediaItem>, O2Error> {
    use futures_util::StreamExt;
    let ids = subtree_folders(folders, top);
    if ids.is_empty() || folders.iter().any(|f| f.id == top && f.name == "/") {
        return client.get_all_media_uncached(auth).await;
    }
    let pages = |n: usize| n.div_ceil(crate::api::MEDIA_PAGE_SIZE).max(1);
    let mut per_folder: HashMap<u64, usize> = ids.iter().map(|id| (*id, 0)).collect();
    for m in cached {
        if let Some(n) = m.folderid.and_then(|f| per_folder.get_mut(&f)) {
            *n += 1;
        }
    }
    let by_folder: usize = per_folder.values().map(|n| pages(*n)).sum();
    if by_folder >= pages(cached.len()) {
        return client.get_all_media_uncached(auth).await;
    }
    let lists: Vec<Vec<crate::api::MediaItem>> = futures_util::stream::iter(ids)
        .map(|id| client.get_folder_media(id, auth))
        .buffered(FOLDERS_AT_ONCE)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<_, _>>()?;
    Ok(lists.into_iter().flatten().collect())
}

/// `top` and the folders inside it, at any depth (`top` first); none if
/// `folders` doesn't have it.
pub(super) fn subtree_folders(folders: &[crate::api::FolderEntry], top: u64) -> Vec<u64> {
    if !folders.iter().any(|f| f.id == top) {
        return Vec::new();
    }
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    for f in folders {
        if f.id != f.parentid {
            children.entry(f.parentid).or_default().push(f.id);
        }
    }
    let (mut out, mut seen) = (vec![top], HashSet::from([top]));
    let mut i = 0;
    while i < out.len() {
        for c in children.get(&out[i]).into_iter().flatten() {
            if seen.insert(*c) {
                out.push(*c);
            }
        }
        i += 1;
    }
    out
}

/// `mirror::plan` again, on the directory as it is now and the account
/// as the server lists it now (no cache), with those listings.
pub(super) async fn replan(
    client: &O2Client,
    auth: &AuthConfig,
    local_dir: &Path,
    top: u64,
) -> Result<
    (
        mirror::Plan,
        Vec<crate::api::FolderEntry>,
        Vec<crate::api::MediaItem>,
    ),
    O2Error,
> {
    let dir = local_dir.to_path_buf();
    let entries = spawn_blocking_io(move || {
        let mut entries = Vec::new();
        let mut skipped = 0;
        walk_dir(&dir, &mut entries, &mut skipped)?;
        Ok(entries)
    })
    .await?;
    let folders = client.get_all_folders(auth).await?;
    // The whole account, not only `top`'s folders as for the first plan:
    // a folder's own listing can take longer to show a file added or
    // moved, and this is the plan that deletes.
    let media = client.get_all_media_uncached(auth).await?;
    let files = cloud_files_of(&media, &folders);
    let plan =
        mirror::plan(local_dir, &entries, &[], top, &folders, &files).map_err(O2Error::Invalid)?;
    Ok((plan, folders, media))
}

/// Say, and add to `--json`, what became of a `--delete`.
pub(super) fn report_deletion(
    d: &mirror::Deletion,
    cloud_dir: &str,
    action: &str,
    error: Option<&O2Error>,
) {
    let shown = format!("{}{}", d.path, if d.is_folder { "/" } else { "" });
    let mut entry = deletion_entry(d, action, cloud_dir);
    match error {
        None => crate::info!("  🗑 {}", shown),
        Some(e) => {
            crate::warn!("  ⚠ Couldn't move {} to the trash: {}", shown, e);
            entry["error"] = e.item_json();
        }
    }
    crate::events::emit("item", entry);
}

/// A `--delete` entry for `--json` and `--json-lines`.
/// What `--delete` sends to the trash, as an item: `cloud_dir` is the
/// mirrored folder's path in the cloud (`d.path` is inside it).
pub(super) fn deletion_entry(
    d: &mirror::Deletion,
    action: &str,
    cloud_dir: &str,
) -> serde_json::Value {
    let name = d.path.rsplit('/').next().unwrap_or(&d.path);
    serde_json::json!({
        "kind": if d.is_folder { "folder" } else { "file" },
        "action": action,
        "ids": [d.id],
        "name": name,
        "path": super::join_path(cloud_dir, &d.path),
        "files": d.files,
        "folders": d.folders,
    })
}

/// The line `upload-dir` prints for a file it changed in the cloud:
/// `+ path` for one uploaded (in parts, or resumed, said), `↻ path` for
/// one updated. `None` for the rest: already there, left alone, empty,
/// failed (failures and conflicts are warnings of their own).
pub(super) fn change_line(outcome: &Result<FileOutcome, O2Error>, local: &str) -> Option<String> {
    let parts = |up: &Uploaded| match (up.parts, up.skipped) {
        (0, _) => String::new(),
        (n, 0) => format!(" ({} parts)", n),
        (n, skipped) => format!(
            " (resumed: {} of {} parts sent)",
            n.saturating_sub(skipped),
            n
        ),
    };
    match outcome {
        // An empty image has no IDs: nothing was sent.
        Ok(FileOutcome::Uploaded(up)) if up.skipped < up.ids.len() => {
            Some(format!("  + {}{}", local, parts(up)))
        }
        Ok(FileOutcome::Updated(up, _)) => Some(format!("  ↻ {}{}", local, parts(up))),
        _ => None,
    }
}

/// Print a change line: by default on a run that mirrors (`--update`),
/// where seeing what changed is the point; else with `-v`, so a first
/// upload of many files doesn't print a line each.
pub(super) fn say_change(by_default: bool, line: &str) {
    if crate::ui::level() >= if by_default { 1 } else { 2 } {
        crate::ui::line(line);
    }
}

/// Fill in an `upload-dir` entry from what became of its file: `action`,
/// `skipped`, the IDs (`id` or `parts`, and `ids` always), and what
/// else the outcome says (`replaced`, `cloud`, `error`).
pub(super) fn describe(result: &mut serde_json::Value, outcome: &Result<FileOutcome, O2Error>) {
    let set_ids = |result: &mut serde_json::Value, ids: &[u64], in_parts: bool| {
        if in_parts {
            result["parts"] = ids.to_vec().into();
        } else if let Some(id) = ids.first() {
            result["id"] = (*id).into();
        }
    };
    match outcome {
        Ok(FileOutcome::Uploaded(up)) if up.empty => {
            result["skipped"] = true.into();
            result["action"] = "empty".into();
        }
        Ok(FileOutcome::Uploaded(up)) => {
            let all_skipped = up.skipped == up.ids.len();
            result["skipped"] = all_skipped.into();
            result["action"] = if all_skipped { "skipped" } else { "uploaded" }.into();
            set_ids(result, &up.ids, up.parts > 0);
            if !up.trashed.is_empty() {
                result["duplicates_trashed"] = up.trashed.clone().into();
            }
            if !up.duplicates.is_empty() {
                result["duplicates"] = up.duplicates.clone().into();
            }
        }
        Ok(FileOutcome::Updated(up, old)) => {
            result["skipped"] = false.into();
            result["action"] = "updated".into();
            result["replaced"] = old.clone().into();
            set_ids(result, &up.ids, up.parts > 0);
        }
        // The cloud's copy, as `skipped` entries have.
        Ok(FileOutcome::Older(cloud)) => {
            result["skipped"] = true.into();
            result["action"] = "older".into();
            set_ids(result, cloud, cloud.len() > 1);
        }
        Ok(FileOutcome::Differs(cloud, in_parts)) => {
            result["skipped"] = true.into();
            result["action"] = "differs".into();
            set_ids(result, cloud, *in_parts);
        }
        Ok(FileOutcome::Planned(_)) => {}
        Ok(FileOutcome::Conflict(cloud, in_parts, cloud_size, cloud_ms)) => {
            result["skipped"] = true.into();
            result["action"] = "conflict".into();
            let mut there = serde_json::json!({
                "size": cloud_size,
                "modified": format_date_iso(*cloud_ms),
            });
            set_ids(&mut there, cloud, *in_parts);
            result["cloud"] = there;
        }
        Err(e) => {
            result["error"] = e.item_json();
            result["action"] = "failed".into();
        }
    }
    // Always a list of IDs, whole file or parts.
    let ids = match (result.get("id"), result.get("parts")) {
        (Some(id), _) if id.is_u64() => Some(vec![id.clone()]),
        (_, Some(serde_json::Value::Array(parts))) => Some(parts.clone()),
        _ => None,
    };
    if let Some(ids) = ids {
        result["ids"] = ids.into();
    }
}

/// How many levels below the root folder `id` is (the root is 0).
pub(super) fn folder_level(id: u64, folders: &[crate::api::FolderEntry]) -> usize {
    let parent: HashMap<u64, u64> = folders.iter().map(|f| (f.id, f.parentid)).collect();
    let (mut level, mut current) = (0, id);
    while let Some(&p) = parent.get(&current) {
        if p == 0 || p == current || level > 1000 {
            break;
        }
        level += 1;
        current = p;
    }
    level
}

/// Leave out of `entries` (as `walk_dir` collects them under `root`) what
/// O2 Cloud won't take, given that `root` becomes a folder at `root_level`:
/// folders deeper than `MAX_FOLDER_LEVEL` or with too long a name, with
/// everything in them, and files with too long a name. Returns each one
/// left out with the reason: the folders once, and every file.
pub(super) fn keep_within_o2_limits(
    entries: &mut Vec<(PathBuf, bool)>,
    root: &Path,
    root_level: usize,
) -> Vec<(PathBuf, bool, String)> {
    let mut bad_dirs: Vec<(PathBuf, String)> = Vec::new();
    let mut rejected = Vec::new();
    let mut dirs: Vec<&PathBuf> = entries.iter().filter(|(_, d)| *d).map(|(p, _)| p).collect();
    dirs.sort_by_key(|p| p.components().count()); // parents first
    for dir in dirs {
        if dir.as_path() == root || bad_dirs.iter().any(|(b, _)| dir.starts_with(b)) {
            continue;
        }
        let rel = dir.strip_prefix(root).unwrap_or(dir).components().count();
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let reason = crate::api::folder_name_problem(&name).or_else(|| {
            (root_level + rel > crate::api::MAX_FOLDER_LEVEL).then(|| {
                format!(
                    "{cloud} allows at most {} levels of folders below the root",
                    crate::api::MAX_FOLDER_LEVEL,
                    cloud = crate::service::name()
                )
            })
        });
        if let Some(reason) = reason {
            rejected.push((dir.clone(), true, reason.clone()));
            bad_dirs.push((dir.clone(), reason));
        }
    }
    entries.retain(|(path, is_dir)| {
        if let Some((dir, reason)) = bad_dirs.iter().find(|(b, _)| path.starts_with(b)) {
            if !is_dir {
                let reason = format!("in {}: {}", local_path_in(root, dir), reason);
                rejected.push((path.clone(), false, reason));
            }
            return false;
        }
        if !is_dir {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(reason) = crate::api::upload_name_problem(&name) {
                rejected.push((path.clone(), false, reason));
                return false;
            }
        }
        true
    });
    // Files the cloud would store under one name (`a😀.txt` and `a.txt`
    // are both kept as `a.txt`): each run would take one for the other's
    // copy, and replace it with `--update`. The one stored as it is goes
    // up; those it would change to match it are left out.
    let clashing = stored_name_clashes(entries);
    if !clashing.is_empty() {
        entries.retain(|(path, is_dir)| {
            if *is_dir {
                return true;
            }
            match clashing.iter().find(|(p, _)| p == path) {
                Some((_, reason)) => {
                    rejected.push((path.clone(), false, reason.clone()));
                    false
                }
                None => true,
            }
        });
    }
    rejected
}

/// The files of `entries` left out because the cloud would store another
/// one of their folder's under the same name, each with why.
fn stored_name_clashes(entries: &[(PathBuf, bool)]) -> Vec<(PathBuf, String)> {
    // The name each is kept as: emoji dropped, quotes and a final dot off.
    let stored = |name: &str| {
        let kept = crate::util::o2_renamed(name, false)
            .unwrap_or_else(|| crate::util::o2_name(name).into_owned());
        crate::util::match_key(&kept)
    };
    let mut groups: HashMap<(&Path, String), Vec<(&PathBuf, String)>> = HashMap::new();
    for (path, is_dir) in entries {
        if *is_dir {
            continue;
        }
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
            let name = name.to_string_lossy().into_owned();
            groups
                .entry((parent, stored(&name)))
                .or_default()
                .push((path, name));
        }
    }
    let mut out = Vec::new();
    for members in groups.into_values() {
        // Names that differ only in how their accents are encoded are the
        // same name (see `accent_twins`): not a clash. (Composed as they
        // are: `match_key` would drop the emoji that tell them apart.)
        let distinct: HashSet<String> = members
            .iter()
            .map(|(_, n)| {
                use unicode_normalization::UnicodeNormalization;
                n.nfc().collect::<String>()
            })
            .collect();
        if distinct.len() < 2 {
            continue;
        }
        let kept_as_is: Vec<&String> = members
            .iter()
            .filter(|(_, n)| {
                crate::util::o2_renamed(n, false).is_none() && crate::util::o2_name(n) == n.as_str()
            })
            .map(|(_, n)| n)
            .collect();
        for (path, name) in &members {
            if kept_as_is.contains(&name) {
                continue;
            }
            let others: Vec<&str> = members
                .iter()
                .filter(|(_, n)| n != name)
                .map(|(_, n)| n.as_str())
                .collect();
            out.push((
                (*path).clone(),
                format!(
                    "{} would store it under the same name as {}, and couldn't tell their \
                     copies apart: rename it",
                    crate::service::name(),
                    others.join(", ")
                ),
            ));
        }
    }
    out
}

/// `file_path` inside the uploaded directory `local_dir`, with `/` on
/// every platform.
pub(super) fn local_path_in(local_dir: &Path, file_path: &Path) -> String {
    file_path
        .strip_prefix(local_dir)
        .unwrap_or(file_path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Return the ID of the folder `name` inside `parent`, creating it if it
/// doesn't exist yet.
/// Folders `upload-dir` creates at the same time (siblings, or cousins:
/// never one inside another being created).
const FOLDERS_AT_ONCE: usize = 4;

pub(super) async fn ensure_folder(
    client: &O2Client,
    auth: &AuthConfig,
    existing_folders: &[crate::api::FolderEntry],
    name: &str,
    parent: u64,
    exact: bool,
) -> Result<u64, O2Error> {
    // As O2 Cloud stores it: a local `viaje 📷` is the cloud's `viaje `,
    // and a decomposed `é` its composed one (#84).
    if let Some(f) = find_folder_entry(existing_folders, name, parent, exact) {
        crate::detail!("  📁 {}/ (exists id:{})", name, f.id);
        return Ok(f.id);
    }
    // New: composed, as the website and phones name it, unless a local
    // sibling differs from it only so.
    let made = if exact {
        std::borrow::Cow::Borrowed(name)
    } else {
        crate::util::composed(name)
    };
    let id = client.create_folder(&made, parent, auth).await?;
    crate::detail!("  📁 {}/ (created id:{})", name, id);
    Ok(id)
}

/// How a directory entry should be treated when walking a local tree.
pub(super) enum EntryKind {
    Dir,
    File,
    /// A symlink pointing at a directory. Never followed: a link back to
    /// an ancestor would otherwise recurse forever.
    SymlinkedDir,
    /// A symlink pointing at nothing (its target is gone, as in a Python
    /// venv whose interpreter was removed): nothing to read, so skipped
    /// with a warning rather than failing the whole run (#61).
    BrokenLink,
    /// Not a file to read through (a FIFO, a socket, a device, or a link
    /// to one): reading a FIFO waits forever, `/dev/zero` never ends.
    Special,
}

pub(super) fn entry_kind(entry: &std::fs::DirEntry) -> EntryKind {
    // `DirEntry::file_type` does not follow symlinks, unlike `Path::is_dir`.
    match entry.file_type() {
        Ok(t) if t.is_dir() => EntryKind::Dir,
        Ok(t) if t.is_symlink() && entry.path().is_dir() => EntryKind::SymlinkedDir,
        // `metadata` follows the link: it fails when there's nothing there.
        Ok(t) if t.is_symlink() && std::fs::metadata(entry.path()).is_err() => {
            EntryKind::BrokenLink
        }
        // What it is, through a link: only a regular file is read.
        _ => match std::fs::metadata(entry.path()) {
            Ok(m) if !m.is_file() => EntryKind::Special,
            // Unreadable here: the upload says why.
            _ => EntryKind::File,
        },
    }
}

/// Files and folders the OS creates for its own use, which shouldn't
/// clutter the cloud. Compared in lowercase.
pub(super) const SYSTEM_NAMES: &[&str] = &[
    "thumbs.db",
    "ehthumbs.db",
    "desktop.ini",
    "$recycle.bin",
    "system volume information",
    "icon\r", // macOS custom folder icon
];

/// Whether a walk skips the entry `name`: hidden entries (starting with
/// `.`: O2 Cloud rejects dotfiles, and dotdirs like `.git` should never
/// be uploaded) and the OS files in `SYSTEM_NAMES`.
pub(super) fn is_skipped_name(name: &str) -> bool {
    name.starts_with('.') || SYSTEM_NAMES.contains(&name.to_lowercase().as_str())
}

/// The extensions given to `--ext`, lowercase and without the leading
/// `*` or dot (`*.JPG` → `jpg`), leaving out empty ones.
pub fn normalize_extensions(extensions: &[String]) -> Vec<String> {
    extensions
        .iter()
        .map(|e| {
            e.trim()
                .trim_start_matches('*')
                .trim_start_matches('.')
                .to_lowercase()
        })
        .filter(|e| !e.is_empty())
        .collect()
}

/// Keep, of the `entries` `walk_dir` collected under `root`, the files
/// with one of the `wanted` extensions (see `normalize_extensions`), the
/// directories that hold one somewhere below, and `root` itself.
pub(super) fn keep_extensions(entries: &mut Vec<(PathBuf, bool)>, root: &Path, wanted: &[String]) {
    // By the end of the name, so `tar.gz` works too.
    let is_wanted = |p: &Path| {
        p.file_name().is_some_and(|n| {
            let name = n.to_string_lossy().to_lowercase();
            wanted.iter().any(|e| {
                name.len() > e.len() + 1
                    && name.ends_with(e.as_str())
                    && name[..name.len() - e.len()].ends_with('.')
            })
        })
    };
    entries.retain(|(p, is_dir)| *is_dir || is_wanted(p));
    let mut needed: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for (path, _) in entries.iter().filter(|(_, is_dir)| !is_dir) {
        for dir in path.ancestors().skip(1) {
            if !needed.insert(dir.to_path_buf()) || dir == root {
                break;
            }
        }
    }
    entries.retain(|(p, is_dir)| !is_dir || p == root || needed.contains(p));
}

/// Recursively collect files and directories under `dir`, skipping the
/// entries `is_skipped_name` rejects.
/// Symlinked files are followed; symlinked directories are skipped.
pub(super) fn walk_dir(
    dir: &Path,
    entries: &mut Vec<(PathBuf, bool)>,
    skipped: &mut u32,
) -> Result<(), O2Error> {
    entries.push((dir.to_path_buf(), true));
    for entry in std::fs::read_dir(dir).map_err(|e| {
        O2Error::Io(std::io::Error::new(
            e.kind(),
            format!("Cannot read dir {}: {}", dir.display(), e),
        ))
    })? {
        let entry = entry.map_err(|e| {
            O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("Read error in {}: {}", dir.display(), e),
            ))
        })?;
        let path = entry.path();
        let skip = path
            .file_name()
            .is_some_and(|n| is_skipped_name(&n.to_string_lossy()));
        if skip {
            *skipped += 1;
            continue;
        }
        match entry_kind(&entry) {
            EntryKind::Dir => walk_dir(&path, entries, skipped)?,
            EntryKind::File => entries.push((path, false)),
            EntryKind::SymlinkedDir => {
                crate::warn!("  ⚠ Skipping symlinked directory {}", path.display())
            }
            EntryKind::BrokenLink => crate::warn!(
                "  ⚠ Skipping {}: a link to something that no longer exists",
                path.display()
            ),
            EntryKind::Special => crate::warn!(
                "  ⚠ Skipping {}: not a regular file (a pipe, a socket or a device)",
                path.display()
            ),
        }
    }
    Ok(())
}

/// Each file's size and modification time, from the list `walk_dir`
/// made; a file gone since is left out.
pub(super) fn local_stats(
    entries: &[(PathBuf, bool)],
) -> HashMap<PathBuf, (u64, Option<std::time::SystemTime>)> {
    entries
        .iter()
        .filter(|(_, is_dir)| !is_dir)
        .filter_map(|(p, _)| {
            let meta = std::fs::metadata(p).ok()?;
            Some((p.clone(), (meta.len(), meta.modified().ok())))
        })
        .collect()
}
