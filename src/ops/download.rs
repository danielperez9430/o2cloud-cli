use super::*;

// ------------------------------------------------------------------
// Download
// ------------------------------------------------------------------

/// Reduce a server-supplied media name to a bare file name that is safe to
/// create in the current directory: any directory components (`../`,
/// absolute paths, either slash style) are stripped, and the rest made
/// safe as `download-dir` does (`local_name`: control characters, and on
/// Windows `<>:"|?*`, trailing dots and spaces, and device names such as
/// `CON`, which would otherwise write into a stream of another file, onto
/// another drive or into a device). Returns `None` if nothing usable
/// remains.
pub(super) fn safe_local_file_name(name: &str, windows: bool) -> Option<String> {
    let last = name.rsplit(['/', '\\']).next()?;
    if matches!(last, "" | "." | "..") {
        return None;
    }
    let safe = download_dir::local_name(last, 0, false, windows);
    // `local_name` falls back to `<id>.bin` when nothing is left.
    (safe != "0.bin" || last == "0.bin").then_some(safe)
}

/// Download a file from O2 Cloud. `target` is a media ID, a file path
/// (`/docs/a.txt`) or a file name if it is unique, as for `rm`.
///
/// If `output` is `None`, the file is saved under its real name in the
/// current directory (falling back to `{id}.bin` if the name is empty or
/// unsafe).
/// Refuses to overwrite an existing local file.
pub async fn download_file(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    output: Option<PathBuf>,
    json: bool,
) -> Result<(), O2Error> {
    // Fetch the signed download URL (and real name) from the media listing
    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, .. } =
        media_for_target(client, auth, target, &folders, Needs::File).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    // `file:<id>`: that file only (`folder:<id>` is `download-dir`'s).
    let typed = match typed_id(target) {
        Some((IdKind::File, id)) => Some(id),
        Some((IdKind::Folder, _)) => {
            return Err(O2Error::Invalid(format!(
                "'{}' is a folder: use `o2cloud download-dir`",
                target
            )))
        }
        Some((IdKind::Link, _)) => {
            return Err(O2Error::Invalid(format!(
                "'{}': give a file (its ID, file:<id> or path)",
                target
            )))
        }
        None => None,
    };
    if let Some(id) = typed {
        if !media.iter().any(|m| m.id == id) {
            return Err(no_such(IdKind::File, id));
        }
    }
    let by_id = typed
        .or_else(|| target.parse::<u64>().ok())
        .and_then(|id| media.iter().find(|m| m.id == id));
    // The file's name and the media items that hold it: one, or the
    // parts of a file uploaded in parts.
    let (name, pieces) = match by_id {
        Some(item) => (item.name.clone(), vec![item]),
        // Not a known ID: resolve as a file path or unique file name.
        None => match find_file(target, &folders, &folder_name, &media) {
            Ok(item) => (item.name.clone(), vec![item]),
            // No such file, but maybe it went up in parts.
            Err(O2Error::NotFound(msg)) => {
                let first = match find_file(&part_name(target, 1), &folders, &folder_name, &media) {
                    Ok(first) => first,
                    Err(O2Error::NotFound(_)) => return Err(O2Error::NotFound(msg)),
                    // Part 1 there twice (a run cut short sent it again):
                    // by its path, the copies are in one folder; the set
                    // is checked below.
                    Err(e @ O2Error::Ambiguous(_)) => {
                        match first_part_copies(target, &folders, &folder_name, &media) {
                            Some(first) => first,
                            None => return Err(e),
                        }
                    }
                    Err(e) => return Err(e),
                };
                let base = target.rsplit('/').next().unwrap_or(target);
                (
                    Some(base.to_string()),
                    file_parts_to_read(first, base, &media)?,
                )
            }
            Err(e) => return Err(e),
        },
    };
    let ids: Vec<u64> = pieces.iter().map(|m| m.id).collect();

    let file_name = || match name
        .as_deref()
        .and_then(|n| safe_local_file_name(n, cfg!(windows)))
    {
        Some(name) => PathBuf::from(name),
        None => PathBuf::from(format!("{}.bin", ids[0])),
    };
    let output_path = match output {
        // A folder that is there: the file goes in it, under its name.
        Some(p) if p.is_dir() => p.join(file_name()),
        Some(p) => p,
        None => file_name(),
    };

    // The file is written in place (an app may follow its size as the
    // progress), with a hidden marker next to it saying which download
    // it is until it's complete: a cut download is resumed by running
    // the same command again, and anything else there is never touched.
    // The marker names the file it was written for too (its inode, or
    // where there are none its creation time): another file put there
    // later, with the marker left behind, is never taken for the partial
    // one and written over.
    let size = pieces.iter().map(|m| m.size).sum::<Option<u64>>();
    let marker = download_marker(&output_path);
    let mark = |file: Option<String>| {
        serde_json::json!({ "ids": ids, "size": size, "file": file }).to_string()
    };
    let resuming = if output_path.exists() {
        let here = file_identity(&output_path);
        match std::fs::read_to_string(&marker) {
            Ok(found) if here.is_some() && found == mark(here) => true,
            _ => {
                return Err(O2Error::Conflict(format!(
                    "Refusing to overwrite existing file: {}",
                    output_path.display()
                )))
            }
        }
    } else {
        false
    };
    let mut file = if resuming {
        tokio::fs::File::from_std(download_dir::open_part(&output_path)?)
    } else {
        let file = crate::api::create_new_file(&output_path).await?;
        // Written once the file is there: a marker never names nothing.
        if let Err(e) =
            crate::config::write_private(&marker, mark(file_identity(&output_path)).as_bytes())
        {
            drop(file);
            let _ = std::fs::remove_file(&output_path);
            return Err(O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("{}: {}", marker.display(), e),
            )));
        }
        file
    };
    let have = file.metadata().await?.len();
    crate::output::start(Some(1), size);
    let bar = crate::ui::start("Downloading", 1, size.unwrap_or(0).saturating_sub(have));
    match (resuming, pieces.len()) {
        (true, _) => crate::info!(
            "→ Resuming {} from {}...",
            output_path.display(),
            format_size(have)
        ),
        (false, 1) => crate::info!("→ Downloading media {}...", ids[0]),
        (false, n) => crate::info!("→ Downloading {} parts ({})...", n, ids[0]),
    }
    // The listing's URL for a single file; parts get a fresh one each,
    // as they may expire during a long join.
    let urls: HashMap<u64, String> = match pieces.as_slice() {
        [item] => item
            .url
            .clone()
            .map(|url| (item.id, url))
            .into_iter()
            .collect(),
        _ => HashMap::new(),
    };
    let local = plain_path(std::path::absolute(&output_path).unwrap_or(output_path.clone()));
    let key = serde_json::json!({ "local": local.display().to_string() });
    let bytes_written = crate::events::track(
        key,
        size.unwrap_or(0),
        download_dir::fetch_pieces(client, auth, &pieces, size, &mut file, &output_path, &urls),
    )
    .await
    .inspect_err(|_| {
        crate::warn!(
            "  (the part downloaded stays in {}: run the same command again to resume)",
            output_path.display()
        );
    })?;
    drop(bar);
    let mtime = pieces[0].modificationdate.or(pieces[0].creationdate);
    download_dir::finish(file, mtime, &output_path).await?;
    let _ = std::fs::remove_file(&marker);

    crate::info!(
        "✓ Downloaded {} to {}",
        format_size(bytes_written),
        output_path.display()
    );
    if json {
        let name = name.unwrap_or_default();
        let folder = pieces[0]
            .folderid
            .filter(|f| folder_name.contains_key(f))
            .map(|f| resolve_path(f, &folder_name, &folders))
            .unwrap_or_else(|| "/".into());
        crate::output::item(&serde_json::json!({
            "kind": "file",
            "action": "downloaded",
            "ids": ids,
            "name": name,
            "path": join_path(&folder, &name),
            "folderid": pieces[0].folderid,
            "local": local.display().to_string(),
            "size": bytes_written,
        }));
        crate::output::summary(serde_json::json!({ "downloaded": 1, "bytes": bytes_written }));
    }
    Ok(())
}

/// `path` without Windows' `\\?\` prefix, which `canonicalize` adds and
/// which people and most programs don't expect.
pub(super) fn plain_path(path: PathBuf) -> PathBuf {
    let text = path.display().to_string();
    match (text.strip_prefix(r"\\?\UNC\"), text.strip_prefix(r"\\?\")) {
        (Some(unc), _) => PathBuf::from(format!(r"\\{}", unc)),
        (None, Some(local)) => PathBuf::from(local),
        _ => path,
    }
}

/// The hidden file that marks `path` as a download in progress:
/// `.<name>.o2dl` next to it.
pub(super) fn download_marker(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{}.o2dl", name))
}

/// The parts of the file `base` uploaded in parts, in order, starting
/// with its first part `first`: every `base.NNN` in the same folder.
/// Fails unless they make a complete file: no part missing between the
/// first and the last, every part but the last the same size, and the
/// last one smaller (`upload_pieces` makes sure of that, so a full-size
/// last part means later ones are missing). Parts can be missing because
/// an upload was cut short, or because the listing lags behind it.
pub(super) fn file_parts<'a>(
    first: &'a crate::api::MediaItem,
    base: &str,
    media: impl IntoIterator<Item = &'a crate::api::MediaItem>,
) -> Result<Vec<&'a crate::api::MediaItem>, O2Error> {
    parts_of_file(first, base, media, false)
}

/// `file_parts`, for reading the file: a part that is in the folder more
/// than once as copies of the same size and date (a run cut between
/// sending it and O2 Cloud listing it sent it again) is taken once, the
/// oldest copy (#69).
pub(super) fn file_parts_to_read<'a>(
    first: &'a crate::api::MediaItem,
    base: &str,
    media: impl IntoIterator<Item = &'a crate::api::MediaItem>,
) -> Result<Vec<&'a crate::api::MediaItem>, O2Error> {
    parts_of_file(first, base, media, true)
}

pub(super) fn parts_of_file<'a>(
    first: &'a crate::api::MediaItem,
    base: &str,
    media: impl IntoIterator<Item = &'a crate::api::MediaItem>,
    copies_ok: bool,
) -> Result<Vec<&'a crate::api::MediaItem>, O2Error> {
    let mut by_number: HashMap<usize, Vec<&crate::api::MediaItem>> = HashMap::new();
    for m in media.into_iter().filter(|m| m.folderid == first.folderid) {
        if let Some(n) = m.name.as_deref().and_then(|n| part_number(base, n)) {
            by_number.entry(n).or_default().push(m);
        }
    }
    let incomplete = |why: String| {
        O2Error::NotFound(format!(
            "a complete set of parts of {}: {}. If they were uploaded a moment \
             ago, try again in a minute; otherwise download the parts by ID",
            base, why
        ))
    };
    let last = by_number.keys().copied().max().unwrap_or(1);
    let parts = (1..=last)
        .map(|n| match by_number.get(&n).map(Vec::as_slice) {
            Some([part]) => Ok(*part),
            Some(found)
                if copies_ok
                    && found.iter().all(|m| {
                        (m.size, m.modificationdate) == (found[0].size, found[0].modificationdate)
                    }) =>
            {
                Ok(*found.iter().min_by_key(|m| m.id).expect("not empty"))
            }
            Some(found) => Err(O2Error::Ambiguous(format!(
                "{} files are named '{}' in that folder (IDs {}); move all but one to the \
                 trash (`o2cloud rm <id>`), or download the parts by ID",
                found.len(),
                part_name(base, n),
                found
                    .iter()
                    .map(|m| m.id.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
            None => Err(incomplete(format!("{} is missing", part_name(base, n)))),
        })
        .collect::<Result<Vec<_>, _>>()?;

    let full = parts[0].size;
    if let Some(odd) = parts[..parts.len() - 1].iter().find(|p| p.size != full) {
        return Err(incomplete(format!(
            "{} isn't the same size as the other parts",
            odd.name.as_deref().unwrap_or("?")
        )));
    }
    let last_part = parts[parts.len() - 1];
    let last_is_smaller = matches!((full, last_part.size), (Some(f), Some(l)) if l < f);
    if !last_is_smaller {
        return Err(incomplete(format!(
            "the parts after {} are missing",
            last_part.name.as_deref().unwrap_or("?")
        )));
    }
    Ok(parts)
}

/// The oldest copy of part 1 of the file `target` (a path, or a bare name
/// searched in the whole account), when it is there more than once in
/// one folder as copies of the same size and date: copies of one part. A
/// name in several folders, or copies that differ, stay ambiguous.
pub(super) fn first_part_copies<'a>(
    target: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    media: &'a [crate::api::MediaItem],
) -> Option<&'a crate::api::MediaItem> {
    let (folder, base) = match target.rsplit_once('/') {
        Some((dir, base)) => {
            let dir = if dir.is_empty() { "/" } else { dir };
            let folder = resolve_target(Some(dir.to_string()), folders, folder_name).ok()?;
            (Some(folder), base)
        }
        None => (None, target),
    };
    let first = part_name(base, 1);
    let copies: Vec<&crate::api::MediaItem> = media
        .iter()
        .filter(|m| m.name.as_deref() == Some(first.as_str()))
        .filter(|m| folder.is_none_or(|f| m.folderid == Some(f)))
        .collect();
    let one = copies.first()?;
    copies
        .iter()
        .all(|m| {
            (m.folderid, m.size, m.modificationdate)
                == (one.folderid, one.size, one.modificationdate)
        })
        .then(|| copies.iter().min_by_key(|m| m.id).copied())
        .flatten()
}

/// How much smaller than the part size a part can be: `upload_pieces`
/// shrinks it a byte at a time while the size is a multiple of it.
pub(super) const PART_SHRINK_MAX: u64 = 64;

/// The part size given in `O2CLOUD_PART_SIZE`, for tests: with it, files
/// go up in parts of that size, and parts of that size are taken for the
/// CLI's (see `made_by_cli`).
/// What tells the file at `path` from another put there later: its
/// device and inode (Unix), or its creation time elsewhere. None if it
/// can't be read.
pub(crate) fn file_identity(path: &std::path::Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!("{}:{}", meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let created = meta.created().ok()?;
        let ns = created
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        Some(format!("created:{}", ns))
    }
}

pub fn test_part_size() -> Option<u64> {
    std::env::var("O2CLOUD_PART_SIZE").ok()?.parse().ok()
}

/// Whether a complete set of parts (see `file_parts`) was made by this
/// CLI (or an app using it) rather than being someone's own `x.001`,
/// `x.002`… volumes, uploaded as files of their own: every part but the
/// last is the CLI's part size, which has always been `DEFAULT_PART_SIZE`
/// (at most a few bytes less: see `upload_pieces`).
pub(crate) fn made_by_cli(parts: &[&crate::api::MediaItem]) -> bool {
    let Some(full) = parts.first().and_then(|p| p.size) else {
        return false;
    };
    parts.len() > 1 && cli_part_size(full, None)
}

/// Whether `size` is a full part of this CLI's: its part size (or
/// `part_size`, an upload's `--part-size`), at most a few bytes less.
pub(crate) fn cli_part_size(size: u64, part_size: Option<u64>) -> bool {
    std::iter::once(DEFAULT_PART_SIZE)
        .chain(test_part_size())
        .chain(part_size)
        .any(|p| size <= p && size + PART_SHRINK_MAX >= p)
}
