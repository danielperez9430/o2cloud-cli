use super::*;

// ------------------------------------------------------------------
// Zip & Upload
// ------------------------------------------------------------------

/// Run synchronous filesystem work on tokio's blocking thread pool.
pub(super) async fn spawn_blocking_io<T, F>(f: F) -> Result<T, O2Error>
where
    F: FnOnce() -> Result<T, O2Error> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(|e| {
        O2Error::Io(std::io::Error::other(format!(
            "Background task failed: {}",
            e
        )))
    })?
}

/// Upload `files` to `folder_id` one after another (`upload`, and the zip
/// of `upload-zip`), going on past a failure. For programs, an item for
/// each file as it's done. Ends with the first conflict or failure's
/// error if there were any: a failure as `Partial` when some files went
/// up.
pub async fn upload_files(
    client: &O2Client,
    auth: &AuthConfig,
    files: &[PathBuf],
    folder_id: Option<u64>,
    opts: &UploadOptions,
    json: bool,
) -> Result<(), O2Error> {
    let bytes: u64 = files
        .iter()
        .filter_map(|f| std::fs::metadata(f).ok())
        .map(|m| m.len())
        .sum();
    crate::output::start(Some(files.len() as u64), Some(bytes));
    // The folder's path, for the items' `path`.
    // A folder list that fails leaves `path` out; the upload goes on.
    let folders = match json {
        true => client.get_all_folders(auth).await.ok(),
        false => None,
    };
    let cloud_dir = folders.and_then(|folders| {
        let root = folders.iter().find(|f| f.name == "/").map(|f| f.id);
        folder_id.or(root).map(|id| {
            let names: HashMap<u64, String> =
                folders.iter().map(|f| (f.id, f.name.clone())).collect();
            resolve_path(id, &names, &folders)
        })
    });
    let emit_from = |entries: &[serde_json::Value], from: usize| {
        for e in &entries[from..] {
            crate::output::item(&upload_item(e.clone(), None, cloud_dir.as_deref()));
        }
    };
    let mut entries = Vec::new();
    let (mut failed, mut conflicts, mut first_error) = (0usize, 0usize, None);
    let single = files.len() == 1;
    // Uploads of the last minutes may not be in a folder's listing yet:
    // then the account's (from the cache), once they show up, so a file
    // sent a moment ago isn't sent again as `name (1)`. Once for all.
    // Two files with the same name in one command: the second must see the
    // first, which the folder's listing won't show yet.
    // By `match_key`: an `é` composed and one decomposed are one name to
    // the cloud now (#84).
    let names: Vec<String> = files
        .iter()
        .filter_map(|f| {
            f.file_name()
                .map(|n| crate::util::match_key(&n.to_string_lossy()))
        })
        .collect();
    let repeated = names
        .iter()
        .enumerate()
        .any(|(i, n)| names[..i].contains(n));
    let largest = files
        .iter()
        .filter_map(|f| std::fs::metadata(f).ok())
        .map(|m| m.len())
        .max()
        .unwrap_or(0);
    let mut listing = if !needs_listing(opts, largest) {
        None
    } else if crate::cache::pending_count(&auth.msisdn) > 0 {
        let (all, unsettled) = client.get_all_media_settled(auth, SETTLE_WAIT).await?;
        if unsettled > 0 {
            crate::warn!(
                "⚠ {} file(s) uploaded moments ago still aren't listed; if any of them is \
                 one of these, it may be uploaded again as `name (1)`",
                unsettled
            );
        }
        Some(all)
    } else if repeated || !crate::cache::provisional_ids(&auth.msisdn).is_empty() {
        // Files uploaded moments ago aren't in the folder's own listing
        // yet, only in the full one (as uploaded): checked against it, a
        // second upload of one is a conflict, not a twin.
        Some(client.get_all_media(auth).await?)
    } else {
        None
    };
    for (n, file) in files.iter().enumerate() {
        let before = entries.len();
        match upload_file(
            client,
            auth,
            file,
            folder_id,
            opts,
            &mut entries,
            listing.as_deref(),
        )
        .await
        {
            Ok(()) => {
                emit_from(&entries, before);
                // What went up, for the next files of this command.
                if let (Some(listing), Some(entry)) = (listing.as_mut(), entries.last()) {
                    let local_ms = std::fs::metadata(file)
                        .and_then(|m| m.modified())
                        .ok()
                        .map(mtime_ms);
                    let item = serde_json::json!({
                        "id": entry["id"], "name": entry["name"], "folder": entry["folderid"],
                        "size": entry["size"], "modificationdate": local_ms,
                    });
                    if let Ok(item) = serde_json::from_value::<crate::api::MediaItem>(item) {
                        listing.push(item);
                    }
                }
            }
            Err(O2Error::SessionExpired) => {
                // This one and the rest weren't uploaded.
                let from = entries.len();
                for rest in &files[n..] {
                    entries.push(failed_entry(rest, &O2Error::SessionExpired));
                }
                emit_from(&entries, from);
                first_error = Some(O2Error::SessionExpired);
                break;
            }
            Err(e) => {
                let message = crate::redact::text(&e.to_string());
                if matches!(e, O2Error::Conflict(_)) {
                    conflicts += 1;
                } else {
                    failed += 1;
                    if !single {
                        crate::warn!("  ⚠ {}: {}", file.display(), message);
                    }
                }
                // A conflict has its entry already (with its error, said
                // here); a failure gets one.
                if entries.len() == before {
                    entries.push(failed_entry(file, &e));
                } else if let Some(last) = entries.last_mut() {
                    if last.get("error").is_none() {
                        last["error"] = e.item_json();
                    }
                }
                emit_from(&entries, before);
                crate::log::warn(
                    "upload",
                    "file failed",
                    serde_json::json!({ "local": file.display().to_string(), "error": message }),
                );
                first_error.get_or_insert(e);
            }
        }
    }
    let count = |action: &str| entries.iter().filter(|e| e["action"] == action).count();
    let bytes: u64 = entries
        .iter()
        .filter(|e| e["action"] == "uploaded" || e["action"] == "updated")
        .filter_map(|e| e["size"].as_u64())
        .sum();
    crate::events::emit(
        "summary",
        serde_json::json!({
            "files": files.len(), "uploaded": count("uploaded"), "updated": count("updated"),
            "skipped": count("skipped") + count("differs"), "conflict": conflicts,
            "failed": count("failed"),
            "bytes": bytes,
        }),
    );
    match first_error {
        None => Ok(()),
        Some(e) if single || matches!(e, O2Error::SessionExpired) => Err(e),
        Some(e) if failed == files.len() => Err(e),
        Some(_) if failed > 0 => Err(O2Error::Partial(format!(
            "{} of {} files failed to upload",
            failed,
            files.len()
        ))),
        Some(_) => Err(O2Error::Conflict(format!(
            "{} file(s) have another size than in the cloud and weren't uploaded",
            conflicts
        ))),
    }
}

/// The entry of a file that wasn't uploaded, with why.
pub(super) fn failed_entry(file: &Path, error: &O2Error) -> serde_json::Value {
    serde_json::json!({
        "local": file.display().to_string(),
        "name": file.file_name().map(|n| n.to_string_lossy().into_owned()),
        "action": "failed",
        "error": error.item_json(),
    })
}
