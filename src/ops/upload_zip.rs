use super::*;
use futures_util::StreamExt;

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
    let done = upload_files_report(client, auth, files, folder_id, opts, json).await?;
    crate::events::emit("summary", done.summary);
    done.result
}

/// What `upload_files_report` did: an entry for each file, the fields of
/// the summary, and how it ended.
pub(super) struct UploadReport {
    pub entries: Vec<serde_json::Value>,
    pub summary: serde_json::Value,
    pub result: Result<(), O2Error>,
}

/// The path in the cloud of `folder_id` (`None`: the root), for the
/// items' `path`; `None` if the folder list can't be had.
pub(super) async fn cloud_dir_of(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: Option<u64>,
) -> Option<String> {
    let folders = client.get_all_folders(auth).await.ok()?;
    let root = folders.iter().find(|f| f.name == "/").map(|f| f.id);
    folder_id.or(root).map(|id| {
        let names: HashMap<u64, String> = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        resolve_path(id, &names, &folders)
    })
}

/// `upload_files`, leaving the summary to the caller (`upload-zip` in
/// volumes calls it once for each).
pub(super) async fn upload_files_report(
    client: &O2Client,
    auth: &AuthConfig,
    files: &[PathBuf],
    folder_id: Option<u64>,
    opts: &UploadOptions,
    json: bool,
) -> Result<UploadReport, O2Error> {
    let bytes: u64 = files
        .iter()
        .filter_map(|f| std::fs::metadata(f).ok())
        .map(|m| m.len())
        .sum();
    crate::output::start(Some(files.len() as u64), Some(bytes));
    // The folder's path, for the items' `path`.
    // A folder list that fails leaves `path` out; the upload goes on.
    let cloud_dir = match json {
        true => cloud_dir_of(client, auth, folder_id).await,
        false => None,
    };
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
    // What became of one file, into `entries` (and an item each): `mine`
    // are the entries `upload_file` made for it.
    let mut settle = |file: &PathBuf,
                      mut mine: Vec<serde_json::Value>,
                      result: Result<(), O2Error>,
                      entries: &mut Vec<serde_json::Value>| {
        let before = entries.len();
        match result {
            Ok(()) => entries.append(&mut mine),
            Err(O2Error::SessionExpired) => {
                entries.push(failed_entry(file, &O2Error::SessionExpired));
                first_error = Some(O2Error::SessionExpired);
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
                if mine.is_empty() {
                    mine.push(failed_entry(file, &e));
                } else if let Some(last) = mine.last_mut() {
                    if last.get("error").is_none() {
                        last["error"] = e.item_json();
                    }
                }
                entries.append(&mut mine);
                crate::log::warn(
                    "upload",
                    "file failed",
                    serde_json::json!({ "local": file.display().to_string(), "error": message }),
                );
                first_error.get_or_insert(e);
            }
        }
        emit_from(entries, before);
    };
    // Several at a time (`-j`), unless two have one name in the cloud (the
    // second must see the first).
    // Names that would meet in the cloud: as O2 Cloud stores them, and a
    // part (`big.bin.001`) as the file it's of (`big.bin` in parts).
    let stored: Vec<String> = files
        .iter()
        .filter_map(|f| f.file_name().map(|n| cloud_key(&n.to_string_lossy())))
        .collect();
    let meet = stored
        .iter()
        .enumerate()
        .any(|(i, n)| stored[..i].contains(n));
    let mut at_once = files.len() > 1 && opts.jobs > 1 && !meet;
    // At a terminal a conflict is asked about, one at a time: they go at
    // once only if the folder has none of their names (by the cache's
    // listing, which has the uploads of the last minutes too). One that
    // shows up anyway is then reported, not asked about.
    let mut no_asking = None;
    if at_once && opts.on_conflict == OnConflict::Ask {
        let there: HashSet<String> = match listing.as_deref() {
            Some(all) => names_in(all, folder_id),
            None => match client.get_all_media(auth).await {
                Ok(all) => names_in(&all, folder_id),
                Err(_) => stored.iter().cloned().collect(),
            },
        };
        if stored.iter().any(|n| there.contains(n)) {
            at_once = false;
        } else {
            no_asking = Some(UploadOptions {
                on_conflict: OnConflict::Fail,
                ..opts.clone()
            });
        }
    }
    let opts = no_asking.as_ref().unwrap_or(opts);
    if at_once {
        // One bar for them all; `upload_file` shows none with jobs > 1.
        let _bar = crate::ui::start("Uploading", files.len() as u64, bytes);
        // Once the session expires, those not started aren't tried.
        let expired = std::sync::atomic::AtomicBool::new(false);
        let (expired, listing) = (&expired, listing.as_deref());
        let mut done = futures_util::stream::iter(files)
            .map(|file| async move {
                let mut mine = Vec::new();
                if expired.load(std::sync::atomic::Ordering::Relaxed) {
                    return (file, mine, Err(O2Error::SessionExpired));
                }
                let result =
                    upload_file(client, auth, file, folder_id, opts, &mut mine, listing).await;
                if matches!(result, Err(O2Error::SessionExpired)) {
                    expired.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
                let moved = result.is_ok()
                    && mine.last().is_some_and(|e| {
                        matches!(e["action"].as_str(), Some("uploaded" | "updated"))
                    });
                crate::ui::file_done(size, moved);
                (file, mine, result)
            })
            .buffer_unordered(opts.jobs);
        while let Some((file, mine, result)) = done.next().await {
            settle(file, mine, result, &mut entries);
        }
    } else {
        // One at a time, each with its own bar.
        let opts = &UploadOptions {
            jobs: 1,
            ..opts.clone()
        };
        for (n, file) in files.iter().enumerate() {
            let mut mine = Vec::new();
            let result = upload_file(
                client,
                auth,
                file,
                folder_id,
                opts,
                &mut mine,
                listing.as_deref(),
            )
            .await;
            // What went up, for the next files of this command.
            if let (Ok(()), Some(listing), Some(entry)) = (&result, listing.as_mut(), mine.last()) {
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
            let expired = matches!(result, Err(O2Error::SessionExpired));
            settle(file, mine, result, &mut entries);
            if expired {
                // The rest weren't uploaded.
                for rest in &files[n + 1..] {
                    settle(rest, Vec::new(), Err(O2Error::SessionExpired), &mut entries);
                }
                break;
            }
        }
    }
    let count = |action: &str| entries.iter().filter(|e| e["action"] == action).count();
    let bytes: u64 = entries
        .iter()
        .filter(|e| e["action"] == "uploaded" || e["action"] == "updated")
        .filter_map(|e| e["size"].as_u64())
        .sum();
    let summary = serde_json::json!({
        "files": files.len(), "uploaded": count("uploaded"), "updated": count("updated"),
        "skipped": count("skipped") + count("differs"), "conflict": conflicts,
        // A conflict's entry says `failed` too: counted once, there.
        "failed": entries
            .iter()
            .filter(|e| e["action"] == "failed" && e["error"]["code"] != "conflict")
            .count(),
        "bytes": bytes,
    });
    let result = match first_error {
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
    };
    Ok(UploadReport {
        entries,
        summary,
        result,
    })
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

/// The names (`match_key`, parts as their file) of the files in
/// `folder` (`None`: the root) in `all`, and those of no folder, which
/// `ls` shows in the root.
fn names_in(all: &[crate::api::MediaItem], folder: Option<u64>) -> HashSet<String> {
    all.iter()
        .filter(|m| m.folderid.is_none() || m.folderid == folder)
        .filter_map(|m| m.name.as_deref())
        .map(cloud_key)
        .collect()
}

/// What a file named `name` is called in the cloud, to tell two that
/// would meet: as O2 Cloud stores it (`match_key`, without the quotes
/// wrapping it or a final dot), and a part (`big.bin.001`) as the file
/// it's of.
pub(super) fn cloud_key(name: &str) -> String {
    let name = crate::util::o2_renamed(name, false).unwrap_or_else(|| name.to_string());
    let base = split_part_name(&name).map_or(name.as_str(), |(base, _)| base);
    crate::util::match_key(base)
}
