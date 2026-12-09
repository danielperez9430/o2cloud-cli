//! `upload-zip`: zip a local directory and upload the `.zip`.
//!
//! A big zip goes up in parts, and a part can fail (O2 Cloud answering
//! `504` at the end of a 4 GB part, then listing it minutes later). The
//! upload carries on where it stopped only with the very same zip: a part
//! already up is taken for this file's by its size and date, so a zip
//! made again (another date) would make it "another version". So the zip
//! is built in a store of its own and kept when the upload fails; the
//! next `upload-zip` of the same directory, unchanged, uploads that one
//! again (and skips what is up) instead of zipping again. It goes once
//! the upload is done.
//!
//! The zip's date is never forged to make a new zip look like the kept
//! one: parts of two different zips would then be joined into a broken
//! file without a word.

use std::path::{Path, PathBuf};

use super::{entry_kind, mtime_ms, spawn_blocking_io, upload_files, EntryKind, UploadOptions};
use crate::api::O2Client;
use crate::config::AuthConfig;
use crate::error::O2Error;
use crate::util::format_size;

/// The fingerprint file's format; another one is never reused. 2: the
/// entries keep their files' dates and permissions (a zip kept by 1 has
/// the zip's own date on every file).
const FORMAT: u32 = 2;
/// A kept zip older than this is removed when another `upload-zip` runs.
const KEEP_DAYS: u64 = 30;
/// ZIP64 from this size of an entry (a bit under 4 GiB: a file that
/// doesn't compress can come out larger than it went in).
const LARGE_ENTRY: u64 = u32::MAX as u64 - 64 * 1024 * 1024;

/// Extensions of files that are compressed already: stored as they are
/// (deflating them takes long and saves next to nothing).
const STORED: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "mp4", "mov", "m4v", "mkv",
    "webm", "avi", "3gp", "mp3", "m4a", "aac", "ogg", "opus", "flac", "zip", "7z", "rar", "gz",
    "tgz", "bz2", "xz", "zst", "jar", "apk", "ipa", "docx", "xlsx", "pptx", "odt", "ods", "odp",
    "epub",
];

/// A file to put in the zip.
#[derive(Debug, Clone, PartialEq)]
struct ZipEntry {
    path: PathBuf,
    /// Its path inside the zip, with `/`.
    name: String,
    size: u64,
    /// Its modification time, in nanoseconds (0 if unknown).
    mtime_ns: u128,
    /// Its permission bits (`rwx`; 0 where there are none, on Windows).
    mode: u32,
}

/// Whether `name` is stored rather than deflated.
fn is_stored(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| STORED.contains(&ext.to_ascii_lowercase().as_str()))
}

/// The files of `dir` to zip, in a fixed order (by their path in the
/// zip). Symlinked directories and broken links are left out, saying so.
#[cfg(test)]
fn zip_entries(dir: &Path) -> Result<Vec<ZipEntry>, O2Error> {
    zip_entries_without(dir, None)
}

/// `zip_entries`, leaving out the directory `skip` (the store of kept
/// zips, when it is inside the directory zipped: `upload-zip ~`).
fn zip_entries_without(dir: &Path, skip: Option<&Path>) -> Result<Vec<ZipEntry>, O2Error> {
    fn walk(
        base: &Path,
        dir: &Path,
        skip: Option<&Path>,
        out: &mut Vec<ZipEntry>,
    ) -> Result<(), O2Error> {
        let read = std::fs::read_dir(dir).map_err(|e| {
            O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("Cannot read dir {}: {}", dir.display(), e),
            ))
        })?;
        for entry in read {
            let entry = entry.map_err(|e| {
                O2Error::Io(std::io::Error::new(
                    e.kind(),
                    format!("Read error in {}: {}", dir.display(), e),
                ))
            })?;
            let path = entry.path();
            match entry_kind(&entry) {
                EntryKind::Dir if Some(path.as_path()) == skip => {}
                // What `download-dir --update --delete` moved aside.
                EntryKind::Dir if entry.file_name() == super::local_mirror::LOCAL_TRASH => {}
                EntryKind::Dir => walk(base, &path, skip, out)?,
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
                EntryKind::File => {
                    let meta = std::fs::metadata(&path).map_err(|e| {
                        O2Error::Io(std::io::Error::new(
                            e.kind(),
                            format!("Cannot read {}: {}", path.display(), e),
                        ))
                    })?;
                    // ZIP entries always use `/` as the separator, whatever
                    // the system's (important on Windows).
                    let name = path
                        .strip_prefix(base)
                        .unwrap_or(&path)
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    let mtime_ns = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_nanos());
                    #[cfg(unix)]
                    let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777;
                    #[cfg(not(unix))]
                    let mode = 0;
                    out.push(ZipEntry {
                        path,
                        name,
                        size: meta.len(),
                        mtime_ns,
                        mode,
                    });
                }
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, skip, &mut out)?;
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// What a zip of `entries` from `source` is made of, as a hash: the same
/// files, sizes and dates give the same one. (Their contents aren't
/// read: a file changed keeping its size and date is taken for the same,
/// as rsync does.)
fn fingerprint(source: &Path, entries: &[ZipEntry]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(format!("o2cloud-zip {}\n", FORMAT));
    h.update(source.to_string_lossy().as_bytes());
    h.update(b"\n");
    for e in entries {
        h.update(e.name.as_bytes());
        h.update(format!("\0{}\0{}\n", e.size, e.mtime_ns));
    }
    hex(&h.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Write a zip of `entries` to `zip_path`, counting the bytes read for
/// the progress bar. Returns the zip's size.
fn write_zip(entries: &[ZipEntry], zip_path: &Path) -> Result<u64, O2Error> {
    let zip_err =
        |e: zip::result::ZipError| O2Error::Io(std::io::Error::other(format!("Zip error: {}", e)));
    // A new file, never one already there (nor a link planted there).
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(zip_path)
        .map_err(|e| {
            O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("Cannot create zip: {}", e),
            ))
        })?;
    let mut zip = zip::ZipWriter::new(file);
    for e in entries {
        let method = if is_stored(&e.name) {
            zip::CompressionMethod::Stored
        } else {
            zip::CompressionMethod::Deflated
        };
        // ZIP64 is written only when asked for (else the crate aborts at
        // the 4 GiB mark). Each file keeps its date and permissions, for a
        // restore to give them back.
        let mut options = zip::write::FullFileOptions::default()
            .compression_method(method)
            .large_file(e.size >= LARGE_ENTRY);
        if let Some(when) = zip_time(e.mtime_ns) {
            options = options.last_modified_time(when);
        }
        if e.mode != 0 {
            options = options.unix_permissions(e.mode);
        }
        // The exact time too, in UTC (the "UT" extended timestamp, which
        // unzip, 7-Zip and others read): the classic one is local time to
        // the second, and holds no time zone.
        let secs = (e.mtime_ns / 1_000_000_000) as u64;
        if e.mtime_ns > 0 && secs <= u32::MAX as u64 {
            let mut ut = vec![1u8];
            ut.extend_from_slice(&(secs as u32).to_le_bytes());
            options
                .add_extra_field(0x5455, ut, false)
                .map_err(zip_err)?;
        }
        zip.start_file(e.name.as_str(), options).map_err(zip_err)?;
        let src = std::fs::File::open(&e.path).map_err(|err| {
            O2Error::Io(std::io::Error::new(
                err.kind(),
                format!("Cannot read {}: {}", e.path.display(), err),
            ))
        })?;
        let mut counted = Counted(src);
        std::io::copy(&mut counted, &mut zip).map_err(|err| {
            O2Error::Io(std::io::Error::other(format!(
                "Zip write error for {}: {}",
                e.path.display(),
                err
            )))
        })?;
        crate::ui::file_done(e.size, true);
    }
    // The central directory; without it the archive is unreadable.
    let file = zip.finish().map_err(zip_err)?;
    file.sync_all().map_err(O2Error::Io)?;
    Ok(file.metadata().map(|m| m.len()).unwrap_or(0))
}

/// A file's modification time (Unix ns) as a zip's classic one: local
/// time where the system says which (Unix), else UTC. None when unknown
/// or out of its range (1980–2107).
fn zip_time(mtime_ns: u128) -> Option<zip::DateTime> {
    if mtime_ns == 0 {
        return None;
    }
    let secs = i64::try_from(mtime_ns / 1_000_000_000).ok()?;
    let (y, mo, d, h, mi, s) = local_parts(secs)?;
    zip::DateTime::from_date_and_time(y, mo, d, h, mi, s).ok()
}

/// `secs` (Unix) as the local calendar's year, month, day, hour, minute
/// and second.
#[cfg(unix)]
fn local_parts(secs: i64) -> Option<(u16, u8, u8, u8, u8, u8)> {
    // `time_t` is 32 bits on some systems: the conversion can fail there.
    #[allow(clippy::useless_conversion)]
    let t: libc::time_t = secs.try_into().ok()?;
    // SAFETY: `localtime_r` writes only into `tm`, which is ours.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return None;
    }
    Some((
        u16::try_from(tm.tm_year + 1900).ok()?,
        u8::try_from(tm.tm_mon + 1).ok()?,
        u8::try_from(tm.tm_mday).ok()?,
        u8::try_from(tm.tm_hour).ok()?,
        u8::try_from(tm.tm_min).ok()?,
        // A leap second (60) as 59.
        u8::try_from(tm.tm_sec.min(59)).ok()?,
    ))
}

/// Without a local time zone to ask for (Windows): UTC.
#[cfg(not(unix))]
fn local_parts(secs: i64) -> Option<(u16, u8, u8, u8, u8, u8)> {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Days since 1970-01-01 as a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    Some((
        u16::try_from(y).ok()?,
        m as u8,
        d as u8,
        (rest / 3600) as u8,
        (rest % 3600 / 60) as u8,
        (rest % 60) as u8,
    ))
}

/// A reader that counts what it reads on the progress bar.
struct Counted<R>(R);

impl<R: std::io::Read> std::io::Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(buf)?;
        crate::ui::count_bytes(n as u64);
        Ok(n)
    }
}

/// Write a zip of `local_dir` to `zip_path`; returns its size.
#[cfg(test)]
pub(super) fn build_zip(local_dir: &Path, zip_path: &Path) -> Result<u64, O2Error> {
    write_zip(&zip_entries(local_dir)?, zip_path)
}

/// Where kept zips live: `O2CLOUD_ZIP_DIR`, or the user's cache directory.
fn store() -> Result<PathBuf, O2Error> {
    match std::env::var_os("O2CLOUD_ZIP_DIR") {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => crate::testing::cache_dir()
            .map(|d| d.join("o2cli").join("zips"))
            .ok_or_else(|| O2Error::Config("Could not determine the cache directory".into())),
    }
}

/// A directory of this user's, made (only for them) if missing. One
/// already there must be theirs, and no one else may write in it, or with
/// `closed` even read it (a store shared with other users, `/tmp/…`,
/// could hold a place planted to catch the zip).
fn private_dir(dir: &Path, closed: bool) -> Result<(), O2Error> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|e| {
        O2Error::Io(std::io::Error::new(
            e.kind(),
            format!("Cannot create {}: {}", dir.display(), e),
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(dir).map_err(O2Error::Io)?;
        // SAFETY: geteuid has no preconditions and can't fail.
        let me = unsafe { libc::geteuid() };
        let others = if closed { 0o077 } else { 0o022 };
        if !meta.is_dir() || meta.uid() != me || meta.mode() & others != 0 {
            return Err(O2Error::Invalid(format!(
                "{} isn't a folder only you can change, so the zip isn't kept there \
                 (set O2CLOUD_ZIP_DIR to one that is)",
                dir.display()
            )));
        }
    }
    Ok(())
}

/// The store's place for the zip of `source` (an absolute path).
fn slot(store: &Path, source: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(source.to_string_lossy().as_bytes());
    store.join(&hex(&h)[..24])
}

/// What is kept next to a zip: what it was made of, and the file itself
/// as it was left (its size and date must still be those).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
struct Kept {
    format: u32,
    fingerprint: String,
    source: String,
    name: String,
    size: u64,
    mtime_ms: u64,
}

const KEPT_FILE: &str = "zip.json";
const LOCK_FILE: &str = "lock";

/// Whether the zip at `zip` is the one `kept` describes, made of
/// `fingerprint`.
fn reusable(kept: &Kept, fingerprint: &str, name: &str, zip: &Path) -> bool {
    if kept.format != FORMAT || kept.fingerprint != fingerprint || kept.name != name {
        return false;
    }
    std::fs::metadata(zip).is_ok_and(|m| {
        m.len() == kept.size && m.modified().map(mtime_ms).ok() == Some(kept.mtime_ms)
    })
}

/// Take the lock of `slot`: `Ok(None)` if a run holds it.
fn lock_slot(slot: &Path) -> Result<Option<std::fs::File>, O2Error> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(slot.join(LOCK_FILE))
        .map_err(O2Error::Io)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(O2Error::Io(std::io::Error::new(
            e.kind(),
            format!(
                "can't lock {} ({}); set O2CLOUD_ZIP_DIR to a local folder",
                slot.display(),
                e
            ),
        ))),
    }
}

/// Remove what an earlier run left in `slot`, the lock aside. A file that
/// can't be removed is an error: it would be taken for this run's.
fn clear_slot(slot: &Path) -> Result<(), O2Error> {
    for e in std::fs::read_dir(slot).map_err(O2Error::Io)? {
        let e = e.map_err(O2Error::Io)?;
        if e.file_name() != LOCK_FILE {
            std::fs::remove_file(e.path()).map_err(|err| {
                O2Error::Io(std::io::Error::new(
                    err.kind(),
                    format!("Cannot remove {}: {}", e.path().display(), err),
                ))
            })?;
        }
    }
    Ok(())
}

/// Remove `slot` while holding its `lock`: its files, the lock file, then
/// the folder (a run starting meanwhile makes its own).
fn remove_slot(slot: &Path, lock: std::fs::File) -> Result<(), O2Error> {
    let cleared = clear_slot(slot);
    let _ = std::fs::remove_file(slot.join(LOCK_FILE));
    drop(lock);
    let _ = std::fs::remove_dir(slot);
    cleared
}

/// Remove zips kept longer than `KEEP_DAYS`, and what a run cut short
/// while zipping left (no `zip.json`) after `CUT_DAYS`; not one a run
/// holds.
fn expire(store: &Path) {
    const CUT_DAYS: u64 = 2;
    let Ok(read) = std::fs::read_dir(store) else {
        return;
    };
    let day = 24 * 3600;
    for slot in read.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let age = |p: &Path| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
        };
        let old = match age(&slot.join(KEPT_FILE)) {
            Some(a) => a.as_secs() > KEEP_DAYS * day,
            // No `zip.json`: by its newest file.
            None => std::fs::read_dir(&slot)
                .map(|r| {
                    r.flatten()
                        .filter_map(|e| age(&e.path()))
                        .min()
                        .is_none_or(|a| a.as_secs() > CUT_DAYS * day)
                })
                .unwrap_or(false),
        };
        if old {
            if let Ok(Some(lock)) = lock_slot(&slot) {
                let _ = remove_slot(&slot, lock);
            }
        }
    }
}

/// A zip ready to upload: kept in the store, held by this run.
pub struct PreparedZip {
    slot: PathBuf,
    pub zip: PathBuf,
    pub size: u64,
    /// Made by this run (not one kept from an earlier one).
    pub built: bool,
    /// Held for the run, so two runs of one directory don't share a zip.
    lock: std::fs::File,
}

impl PreparedZip {
    /// Say that the zip stays, and where, for the next run.
    pub fn say_kept(&self) {
        crate::events::emit(
            "phase",
            serde_json::json!({
                "phase": "zip_kept", "local": self.zip.display().to_string(), "size": self.size,
            }),
        );
        crate::warn!(
            "  ⚠ The zip is kept at {} ({}): run the same `o2cloud upload-zip` again to \
             carry on with it (what is up is skipped), or `--discard` to delete it",
            self.zip.display(),
            format_size(self.size)
        );
    }
}

/// Zip `local_dir`, or take the zip kept from a failed upload of it if
/// the directory hasn't changed since.
pub async fn prepare_zip(local_dir: &Path) -> Result<PreparedZip, O2Error> {
    prepare_zip_in(&store()?, local_dir).await
}

async fn prepare_zip_in(store: &Path, local_dir: &Path) -> Result<PreparedZip, O2Error> {
    let source = local_dir.canonicalize().map_err(O2Error::Io)?;
    // `file_name()` is `None` for a root.
    let dir_name = source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archive".to_string());
    let name = format!("{}.zip", dir_name);
    private_dir(store, false)?;
    let store = store.canonicalize().map_err(O2Error::Io)?;
    expire(&store);
    let slot = slot(&store, &source);
    private_dir(&slot, true)?;
    let Some(lock) = lock_slot(&slot)? else {
        return Err(O2Error::Invalid(format!(
            "another upload-zip of {} is running; wait for it to finish",
            local_dir.display()
        )));
    };

    crate::info!("→ Looking at {}...", local_dir.display());
    let (src, skip) = (source.clone(), store.clone());
    let entries = spawn_blocking_io(move || zip_entries_without(&src, Some(&skip))).await?;
    let fp = fingerprint(&source, &entries);
    let zip = slot.join(&name);
    let kept: Option<Kept> = std::fs::read(slot.join(KEPT_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    match &kept {
        Some(kept) if reusable(kept, &fp, &name, &zip) => {
            crate::info!(
                "  Uploading the zip kept from an earlier run ({}), as {} hasn't changed since",
                format_size(kept.size),
                local_dir.display()
            );
            return Ok(PreparedZip {
                slot,
                zip,
                size: kept.size,
                built: false,
                lock,
            });
        }
        Some(kept) if kept.fingerprint != fp => crate::warn!(
            "  ⚠ {} has changed since the zip kept from an earlier run: zipping it again. \
             The parts of the old zip already up don't fit the new one (a conflict: \
             `--on-conflict overwrite` replaces them)",
            local_dir.display()
        ),
        Some(_) => crate::warn!(
            "  ⚠ The zip kept from an earlier run isn't as it was left (or is from another \
             version): zipping {} again",
            local_dir.display()
        ),
        None => {}
    }
    // Nothing else of an earlier run stays: a half-written zip is never
    // taken for a whole one.
    clear_slot(&slot)?;

    let bytes: u64 = entries.iter().map(|e| e.size).sum();
    crate::info!(
        "→ Zipping {} ({}, {} files)...",
        local_dir.display(),
        format_size(bytes),
        entries.len()
    );
    crate::events::emit(
        "phase",
        serde_json::json!({ "phase": "zipping", "files": entries.len(), "bytes": bytes }),
    );
    let partial = slot.join(format!("{}.partial", name));
    let size = {
        let _bar = crate::ui::start("Zipping", entries.len() as u64, bytes);
        let path = partial.clone();
        let written = spawn_blocking_io(move || write_zip(&entries, &path)).await;
        match written {
            Ok(size) => size,
            Err(e) => {
                let _ = std::fs::remove_file(&partial);
                return Err(e);
            }
        }
    };
    std::fs::rename(&partial, &zip).map_err(O2Error::Io)?;
    // What it is made of goes last: a zip without it is never reused.
    let meta = std::fs::metadata(&zip).map_err(O2Error::Io)?;
    let kept = Kept {
        format: FORMAT,
        fingerprint: fp,
        source: source.to_string_lossy().into_owned(),
        name,
        size,
        mtime_ms: meta.modified().map(mtime_ms).unwrap_or(0),
    };
    let json = serde_json::to_vec_pretty(&kept).unwrap_or_default();
    std::fs::write(slot.join(KEPT_FILE), json).map_err(O2Error::Io)?;
    crate::info!("  Created {} ({})", zip.display(), format_size(size));
    crate::events::emit(
        "phase",
        serde_json::json!({ "phase": "zipped", "local": zip.display().to_string(), "size": size }),
    );
    Ok(PreparedZip {
        slot,
        zip,
        size,
        built: true,
        lock,
    })
}

/// Upload a prepared zip. Done: it goes. Failed: it stays for the next
/// run, which says where it is.
pub async fn upload_prepared_zip(
    client: &O2Client,
    auth: &AuthConfig,
    prepared: PreparedZip,
    folder_id: Option<u64>,
    opts: &UploadOptions,
    json: bool,
) -> Result<(), O2Error> {
    let result = upload_files(
        client,
        auth,
        std::slice::from_ref(&prepared.zip),
        folder_id,
        opts,
        json,
    )
    .await;
    // The zip, and whether it stays for the next run.
    crate::output::summary(serde_json::json!({
        "zip": {
            "local": prepared.zip.display().to_string(),
            "size": prepared.size,
            "kept": result.is_err(),
        }
    }));
    match &result {
        Ok(()) => {
            let (slot, zip) = (prepared.slot.clone(), prepared.zip.clone());
            if let Err(e) = remove_slot(&slot, prepared.lock) {
                crate::warn!(
                    "  ⚠ Uploaded, but the zip couldn't be deleted ({}): delete {} yourself",
                    e,
                    zip.display()
                );
            }
        }
        Err(_) => prepared.say_kept(),
    }
    result
}

/// Delete the zip kept for `local_dir` (which needn't exist any more).
/// Returns its size, if there was one.
pub fn discard_zip(local_dir: &Path) -> Result<Option<u64>, O2Error> {
    discard_zip_in(&store()?, local_dir)
}

/// `path` made absolute and canonical as far as it exists (a directory
/// moved or deleted since is still named as it was zipped).
fn canonical_as_far_as_exists(path: &Path) -> Result<PathBuf, O2Error> {
    let abs = std::path::absolute(path).map_err(O2Error::Io)?;
    let mut rest = Vec::new();
    let mut head = abs.as_path();
    loop {
        if let Ok(c) = head.canonicalize() {
            return Ok(rest.iter().rev().fold(c, |p, part| p.join(part)));
        }
        match (head.parent(), head.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                head = parent;
            }
            _ => return Ok(abs),
        }
    }
}

fn discard_zip_in(store: &Path, local_dir: &Path) -> Result<Option<u64>, O2Error> {
    let source = canonical_as_far_as_exists(local_dir)?;
    let store = store.canonicalize().unwrap_or_else(|_| store.to_path_buf());
    let slot = slot(&store, &source);
    if !slot.is_dir() {
        return Ok(None);
    }
    let Some(lock) = lock_slot(&slot)? else {
        return Err(O2Error::Invalid(format!(
            "an upload-zip of {} is running; wait for it to finish",
            local_dir.display()
        )));
    };
    let size = std::fs::read(slot.join(KEPT_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<Kept>(&b).ok())
        .map(|k| k.size);
    remove_slot(&slot, lock)?;
    Ok(Some(size.unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("o2cli_zipup_{}_{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn set_mtime(path: &Path, secs: u64) {
        let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn test_is_stored() {
        for n in ["a.JPG", "b/c.mp4", "d.tar.gz", "e.docx", "f.HEIC"] {
            assert!(is_stored(n), "{n}");
        }
        for n in ["a.txt", "b.csv", "noext", "c.jpg.txt", "d.pdf", "e.bmp"] {
            assert!(!is_stored(n), "{n}");
        }
    }

    #[test]
    fn test_entries_sorted_and_fingerprint() {
        let d = tmp("fp");
        let src = d.join("src");
        std::fs::create_dir_all(src.join("b")).unwrap();
        std::fs::create_dir_all(src.join(".o2cloud-trash/2026")).unwrap();
        // Made out of order: listed by name.
        for (p, body) in [
            ("z.txt", "z"),
            ("b/x.txt", "xx"),
            ("a.txt", "aaa"),
            (".hidden", "h"),
            (".o2cloud-trash/2026/old.txt", "o"),
        ] {
            std::fs::write(src.join(p), body).unwrap();
            set_mtime(&src.join(p), 1_700_000_000);
        }
        let entries = zip_entries(&src).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        // Hidden files go in the zip, as before; what download-dir moved
        // aside doesn't.
        assert_eq!(names, vec![".hidden", "a.txt", "b/x.txt", "z.txt"]);
        let fp = fingerprint(&src, &entries);
        assert_eq!(fp, fingerprint(&src, &zip_entries(&src).unwrap()));
        // Another source path, a size, a date, a file more or less, a
        // rename (even of one that isn't the newest): another fingerprint.
        assert_ne!(fp, fingerprint(&d, &entries));
        let changes: Vec<Box<dyn Fn()>> = vec![
            Box::new(|| {
                std::fs::write(src.join("a.txt"), "aaaa").unwrap();
                set_mtime(&src.join("a.txt"), 1_700_000_000);
            }),
            Box::new(|| set_mtime(&src.join("a.txt"), 1_600_000_000)),
            Box::new(|| std::fs::write(src.join("new.txt"), "n").unwrap()),
            Box::new(|| std::fs::remove_file(src.join("z.txt")).unwrap()),
            Box::new(|| std::fs::rename(src.join("b/x.txt"), src.join("b/y.txt")).unwrap()),
        ];
        let mut seen = vec![fp];
        for change in changes {
            change();
            let now = fingerprint(&src, &zip_entries(&src).unwrap());
            assert!(!seen.contains(&now));
            seen.push(now);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn test_write_zip_reads_back_and_stores_compressed() {
        let d = tmp("write");
        let src = d.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.txt"), "hello ".repeat(1000)).unwrap();
        std::fs::write(src.join("sub").join("p.jpg"), [7u8; 5000]).unwrap();
        let zip_path = d.join("out.zip");
        crate::ui::count_bytes(0);
        let size = build_zip(&src, &zip_path).unwrap();
        assert_eq!(size, std::fs::metadata(&zip_path).unwrap().len());
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap()).unwrap();
        {
            let a = archive.by_name("a.txt").unwrap();
            assert_eq!(a.compression(), zip::CompressionMethod::Deflated);
            assert!(a.compressed_size() < 6000);
        }
        {
            let p = archive.by_name("sub/p.jpg").unwrap();
            assert_eq!(p.compression(), zip::CompressionMethod::Stored);
            assert_eq!(p.compressed_size(), 5000);
        }
        let mut text = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("a.txt").unwrap(), &mut text).unwrap();
        assert_eq!(text, "hello ".repeat(1000));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(not(unix))]
    #[test]
    fn test_utc_parts() {
        assert_eq!(local_parts(1_614_834_367), Some((2021, 3, 4, 5, 6, 7)));
        assert_eq!(local_parts(951_782_400), Some((2000, 2, 29, 0, 0, 0)));
        assert_eq!(local_parts(0), Some((1970, 1, 1, 0, 0, 0)));
    }

    #[test]
    fn test_zip_keeps_dates_and_permissions() {
        let d = tmp("dates");
        let src = d.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let file = src.join("run.sh");
        std::fs::write(&file, "echo hi").unwrap();
        // 2021-03-04 05:06:07 UTC.
        let secs = 1_614_834_367u64;
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(when)
            .unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o750))
            .unwrap();
        let zip_path = d.join("out.zip");
        crate::ui::count_bytes(0);
        build_zip(&src, &zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap()).unwrap();
        let entry = archive.by_name("run.sh").unwrap();
        // The classic date: the file's, in local time (UTC without one).
        let (y, mo, day, h, mi, s) = local_parts(secs as i64).unwrap();
        let got = entry.last_modified().unwrap();
        assert_eq!(
            (
                got.year(),
                got.month(),
                got.day(),
                got.hour(),
                got.minute(),
                got.second()
            ),
            (y, mo, day, h, mi, s - s % 2)
        );
        // The exact one, in UTC.
        let ut = entry.extra_data_fields().find_map(|f| match f {
            zip::extra_fields::ExtraField::ExtendedTimestamp(t) => t.mod_time(),
            _ => None,
        });
        assert_eq!(ut, Some(secs as u32));
        #[cfg(unix)]
        assert_eq!(entry.unix_mode().unwrap() & 0o777, 0o750);
        drop(entry);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn test_large_entry_threshold() {
        // A file that doesn't compress, just under 4 GiB, can grow past
        // it: ZIP64 well before.
        assert!(LARGE_ENTRY < u32::MAX as u64);
        assert!(u32::MAX as u64 - LARGE_ENTRY >= 32 * 1024 * 1024);
    }

    #[test]
    fn test_reusable() {
        let d = tmp("reuse");
        let zip = d.join("x.zip");
        std::fs::write(&zip, b"zipdata").unwrap();
        set_mtime(&zip, 1_700_000_000);
        let kept = Kept {
            format: FORMAT,
            fingerprint: "fp".into(),
            source: "/x".into(),
            name: "x.zip".into(),
            size: 7,
            mtime_ms: 1_700_000_000_000,
        };
        assert!(reusable(&kept, "fp", "x.zip", &zip));
        assert!(!reusable(&kept, "other", "x.zip", &zip));
        assert!(!reusable(&kept, "fp", "y.zip", &zip));
        assert!(!reusable(
            &Kept {
                format: 0,
                ..kept.clone()
            },
            "fp",
            "x.zip",
            &zip
        ));
        // The file itself changed (size or date): not that zip any more.
        set_mtime(&zip, 1_700_000_002);
        assert!(!reusable(&kept, "fp", "x.zip", &zip));
        set_mtime(&zip, 1_700_000_000);
        std::fs::write(&zip, b"zipdata!").unwrap();
        set_mtime(&zip, 1_700_000_000);
        assert!(!reusable(&kept, "fp", "x.zip", &zip));
        assert!(!reusable(&kept, "fp", "x.zip", &d.join("missing.zip")));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[tokio::test]
    async fn test_prepare_keeps_reuses_and_locks() {
        let d = tmp("prepare");
        let src = d.join("photos");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), "aaa").unwrap();
        // The store inside the directory zipped (as `upload-zip ~` with the
        // cache folder): left out of the zip.
        let store = src.join(".cache").join("zips");

        let first = prepare_zip_in(&store, &src).await.unwrap();
        assert!(first.built);
        assert!(first.zip.ends_with("photos.zip"));
        let names: Vec<String> = zip::ZipArchive::new(std::fs::File::open(&first.zip).unwrap())
            .unwrap()
            .file_names()
            .map(|n| n.unwrap().into_owned())
            .collect();
        assert_eq!(names, vec!["a.txt"]);
        let (zip, mtime) = (
            first.zip.clone(),
            std::fs::metadata(&first.zip).unwrap().modified().unwrap(),
        );
        // A second run while the first holds it: refused.
        assert!(matches!(
            prepare_zip_in(&store, &src).await,
            Err(O2Error::Invalid(_))
        ));
        drop(first);
        // Unchanged (the kept zip inside it doesn't count): the same file,
        // untouched.
        let again = prepare_zip_in(&store, &src).await.unwrap();
        assert!(!again.built);
        assert_eq!(again.zip, zip);
        assert_eq!(std::fs::metadata(&zip).unwrap().modified().unwrap(), mtime);
        drop(again);
        // A half-written zip of a run cut short is never taken, nor
        // written over in place.
        let slot = zip.parent().unwrap().to_path_buf();
        std::fs::write(slot.join("photos.zip.partial"), b"half").unwrap();
        std::fs::write(slot.join("stray"), b"x").unwrap();
        std::fs::write(src.join("b.txt"), "b").unwrap();
        let rebuilt = prepare_zip_in(&store, &src).await.unwrap();
        assert!(rebuilt.built);
        assert!(!slot.join("photos.zip.partial").exists());
        assert!(!slot.join("stray").exists());
        drop(rebuilt);
        // Discarded: gone; and with the directory gone too, still found.
        std::fs::write(src.join("c.txt"), "c").unwrap();
        let kept = prepare_zip_in(&store, &src).await.unwrap();
        drop(kept);
        let moved = d.join("elsewhere");
        let store_out = d.join("store2");
        std::fs::create_dir_all(&store_out).unwrap();
        let other = prepare_zip_in(&store_out, &src).await.unwrap();
        let other_slot = other.zip.parent().unwrap().to_path_buf();
        drop(other);
        assert!(discard_zip_in(&store, &src).unwrap().is_some());
        assert!(!slot.exists());
        assert_eq!(discard_zip_in(&store, &src).unwrap(), None);
        std::fs::rename(&src, &moved).unwrap();
        assert!(discard_zip_in(&store_out, &src).unwrap().is_some());
        assert!(!other_slot.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn test_expire_and_private_dir() {
        let d = tmp("expire");
        let store = d.join("store");
        private_dir(&store, false).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 24 * 3600);
        let mk = |name: &str, files: &[&str]| {
            let slot = store.join(name);
            std::fs::create_dir_all(&slot).unwrap();
            for f in files {
                std::fs::write(slot.join(f), b"x").unwrap();
                let file = std::fs::OpenOptions::new()
                    .write(true)
                    .open(slot.join(f))
                    .unwrap();
                file.set_modified(old).unwrap();
            }
            slot
        };
        let kept_old = mk("a", &["zip.json", "x.zip"]);
        let cut_old = mk("b", &["x.zip.partial"]);
        let fresh = store.join("c");
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::write(fresh.join("zip.json"), b"{}").unwrap();
        let held = mk("d", &["zip.json"]);
        let lock = lock_slot(&held).unwrap().unwrap();
        // Held: another try says so, without an error.
        assert!(lock_slot(&held).unwrap().is_none());
        expire(&store);
        assert!(!kept_old.exists() && !cut_old.exists());
        assert!(fresh.exists() && held.exists());
        drop(lock);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let open = d.join("open");
            std::fs::create_dir_all(&open).unwrap();
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
            // Fine for the store, not for a zip's own place.
            private_dir(&open, false).unwrap();
            assert!(matches!(private_dir(&open, true), Err(O2Error::Invalid(_))));
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
            assert!(matches!(
                private_dir(&open, false),
                Err(O2Error::Invalid(_))
            ));
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
