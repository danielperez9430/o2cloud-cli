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
//!
//! A directory whose zip could pass what O2 Cloud takes in one file goes
//! up in volumes instead: zips of their own (`name.001.zip`, …), each made,
//! uploaded and deleted before the next, so the disk only has to hold one
//! (#118). Those already up are written down next to it, so a run that
//! carries on doesn't make them again.

use std::path::{Path, PathBuf};

use super::{
    cloud_dir_of, entry_kind, mtime_ms, root_folder_id, spawn_blocking_io, upload_files,
    upload_files_report, upload_item, EntryKind, UploadOptions, SETTLE_WAIT,
};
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
/// The volumes already up (`Progress`).
const VOLUMES_FILE: &str = "volumes.json";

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
    clear_slot_but(slot, &[LOCK_FILE])
}

/// Remove what is in `slot`, except the files named in `keep`.
fn clear_slot_but(slot: &Path, keep: &[&str]) -> Result<(), O2Error> {
    for e in std::fs::read_dir(slot).map_err(O2Error::Io)? {
        let e = e.map_err(O2Error::Io)?;
        if !keep.iter().any(|k| e.file_name() == *k) {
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
        // With volumes up, the list of them counts as the zip kept.
        let kept = age(&slot.join(KEPT_FILE)).or_else(|| age(&slot.join(VOLUMES_FILE)));
        let old = match kept {
            Some(a) => a.as_secs() > KEEP_DAYS * day,
            // Neither: by its newest file.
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
        say_kept(&self.zip, self.size);
    }
}

fn say_kept(zip: &Path, size: u64) {
    crate::events::emit(
        "phase",
        serde_json::json!({
            "phase": "zip_kept", "local": zip.display().to_string(), "size": size,
        }),
    );
    crate::warn!(
        "  ⚠ The zip is kept at {} ({}): run the same `o2cloud upload-zip` again to \
         carry on with it (what is up is skipped), or `--discard` to delete it",
        zip.display(),
        format_size(size)
    );
}

/// A directory ready to upload: as one zip, or in volumes.
pub enum Prepared {
    One(PreparedZip),
    Volumes(ZipVolumes),
}

/// One of the zips a large directory goes up in.
struct Volume {
    name: String,
    entries: Vec<ZipEntry>,
    fingerprint: String,
}

/// A directory to upload in volumes, held by this run.
pub struct ZipVolumes {
    slot: PathBuf,
    volumes: Vec<Volume>,
    /// Held for the run, as `PreparedZip`'s.
    lock: std::fs::File,
}

/// The volumes of a directory already up (`VOLUMES_FILE`).
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Progress {
    format: u32,
    done: Vec<DoneVolume>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct DoneVolume {
    name: String,
    fingerprint: String,
    folder: u64,
    ids: Vec<u64>,
    size: u64,
}

impl Progress {
    fn read(slot: &Path) -> Progress {
        std::fs::read(slot.join(VOLUMES_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice::<Progress>(&b).ok())
            .filter(|p| p.format == FORMAT)
            .unwrap_or(Progress {
                format: FORMAT,
                done: Vec::new(),
            })
    }

    /// Written aside, then put in place: never half of it.
    fn write(&self, slot: &Path) -> Result<(), O2Error> {
        let aside = slot.join(format!("{VOLUMES_FILE}.new"));
        let json = serde_json::to_vec_pretty(self).unwrap_or_default();
        std::fs::write(&aside, json).map_err(O2Error::Io)?;
        std::fs::rename(&aside, slot.join(VOLUMES_FILE)).map_err(O2Error::Io)
    }

    fn find(&self, volume: &Volume, folder: u64) -> Option<&DoneVolume> {
        self.done.iter().find(|d| {
            d.name == volume.name && d.fingerprint == volume.fingerprint && d.folder == folder
        })
    }
}

/// The most `e` can take in a zip: what deflate adds to a file that
/// doesn't compress, and its two headers.
fn most_in_zip(e: &ZipEntry) -> u64 {
    e.size + e.size / 1000 + 2 * e.name.len() as u64 + 256
}

/// `entries`, in their order, in groups whose zip takes at most `max`. A
/// file that alone may take more is a group of its own (its zip goes up in
/// parts). The same files always make the same groups, and a change only
/// touches those from it on.
fn split_entries(entries: Vec<ZipEntry>, max: u64) -> Vec<Vec<ZipEntry>> {
    let mut groups: Vec<Vec<ZipEntry>> = Vec::new();
    let mut used = 0u64;
    for e in entries {
        let size = most_in_zip(&e);
        match groups.last_mut() {
            Some(group) if used + size <= max => {
                used += size;
                group.push(e);
            }
            _ => {
                used = size;
                groups.push(vec![e]);
            }
        }
    }
    groups
}

/// Get `local_dir` ready to upload. As one zip when it surely fits in a
/// file O2 Cloud takes whole, or with `single`: made now, or the one kept
/// from a failed upload of it if the directory hasn't changed since. Else
/// in volumes, made as they go up.
pub async fn prepare_zip(
    local_dir: &Path,
    single: bool,
    opts: &UploadOptions,
) -> Result<Prepared, O2Error> {
    let limits = (!single).then_some((opts.whole_max, opts.part_size));
    prepare_in(&store()?, local_dir, limits).await
}

/// `prepare_zip`, keeping the zip in `store`; `limits` are the largest
/// zip that goes up as one, and the size of the volumes otherwise (`None`:
/// always one).
async fn prepare_in(
    store: &Path,
    local_dir: &Path,
    limits: Option<(u64, u64)>,
) -> Result<Prepared, O2Error> {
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
    let kept = read_kept(&slot);
    // One kept whole goes on whole, however large (its parts may be up).
    if let Some(kept) = kept.as_ref().filter(|k| reusable(k, &fp, &name, &zip)) {
        say_reused(kept, local_dir);
        return Ok(Prepared::One(PreparedZip {
            slot,
            zip,
            size: kept.size,
            built: false,
            lock,
        }));
    }
    if let Some((whole_max, volume_max)) = limits {
        let most: u64 = entries.iter().map(most_in_zip).sum();
        if entries.len() > 1 && most > whole_max {
            let bytes: u64 = entries.iter().map(|e| e.size).sum();
            let files = entries.len();
            let groups = split_entries(entries, volume_max);
            let digits = groups.len().to_string().len().max(3);
            let volumes: Vec<Volume> = groups
                .into_iter()
                .enumerate()
                .map(|(i, entries)| Volume {
                    name: format!("{}.{:0digits$}.zip", dir_name, i + 1),
                    fingerprint: fingerprint(&source, &entries),
                    entries,
                })
                .collect();
            crate::info!(
                "→ {} ({}, {} files) goes up in {} zips, each made, uploaded and deleted \
                 before the next",
                local_dir.display(),
                format_size(bytes),
                files,
                volumes.len()
            );
            return Ok(Prepared::Volumes(ZipVolumes {
                slot,
                volumes,
                lock,
            }));
        }
    }
    match &kept {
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
    let size = build_kept(&slot, &source, local_dir, &name, entries, fp).await?;
    Ok(Prepared::One(PreparedZip {
        slot,
        zip,
        size,
        built: true,
        lock,
    }))
}

fn read_kept(slot: &Path) -> Option<Kept> {
    std::fs::read(slot.join(KEPT_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
}

fn say_reused(kept: &Kept, of: &Path) {
    crate::info!(
        "  Uploading the zip kept from an earlier run ({}), as {} hasn't changed since",
        format_size(kept.size),
        of.display()
    );
}

/// Zip `entries` of `source` into `slot` as `name`, and write down what it
/// is made of (`fp`). Returns its size.
async fn build_kept(
    slot: &Path,
    source: &Path,
    local_dir: &Path,
    name: &str,
    entries: Vec<ZipEntry>,
    fp: String,
) -> Result<u64, O2Error> {
    let zip = slot.join(name);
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
        name: name.to_string(),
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
    Ok(size)
}

/// Upload a directory in volumes: each is made, uploaded and deleted
/// before the next. It stops at the first that fails, whose zip is kept;
/// the next run goes on from there, leaving out those already up (if they
/// are still in that folder of the cloud). `session` checks the session,
/// renewing it if it can be, before each upload: a run can last days.
pub async fn upload_zip_volumes(
    local_dir: &Path,
    prepared: ZipVolumes,
    folder_id: Option<u64>,
    opts: &UploadOptions,
    json: bool,
    session: impl AsyncFn() -> Result<(O2Client, AuthConfig), O2Error>,
) -> Result<(), O2Error> {
    let ZipVolumes {
        slot,
        volumes,
        lock,
    } = prepared;
    let source = local_dir.canonicalize().map_err(O2Error::Io)?;
    let total = volumes.len();
    let (client, auth) = session().await?;
    let folder = match folder_id {
        Some(id) => id,
        None => root_folder_id(&client, &auth).await?,
    };
    let mut progress = Progress::read(&slot);
    if !progress.done.is_empty() {
        // Only what is still there: a volume deleted since goes up again.
        let (media, _) = client.get_all_media_settled(&auth, SETTLE_WAIT).await?;
        let there: std::collections::HashMap<u64, Option<u64>> =
            media.iter().map(|m| (m.id, m.folderid)).collect();
        progress.done.retain(|d| {
            d.ids.iter().all(|id| {
                there
                    .get(id)
                    .is_some_and(|f| f.is_none_or(|f| f == d.folder))
            })
        });
    }
    let cloud_dir = match json {
        true => cloud_dir_of(&client, &auth, Some(folder)).await,
        false => None,
    };
    let mut sums = serde_json::Map::new();
    let mut zipped = 0u64;
    let mut finished = 0usize;
    let mut left: Option<(PathBuf, u64)> = None;
    let mut result = Ok(());
    for (i, volume) in volumes.into_iter().enumerate() {
        let zip = slot.join(&volume.name);
        if let Some(done) = progress.find(&volume, folder) {
            crate::info!("= Zip {} of {} ({}) is up already", i + 1, total, done.name);
            let entry = serde_json::json!({
                "local": zip.display().to_string(), "name": done.name, "folderid": folder,
                "size": done.size, "ids": done.ids, "action": "skipped",
            });
            crate::output::item(&upload_item(entry, None, cloud_dir.as_deref()));
            add_sums(&mut sums, &serde_json::json!({ "skipped": 1 }));
            zipped += done.size;
            finished += 1;
            continue;
        }
        crate::info!("→ Zip {} of {}: {}", i + 1, total, volume.name);
        let (name, fp) = (volume.name.clone(), volume.fingerprint.clone());
        let kept = read_kept(&slot).filter(|k| reusable(k, &fp, &name, &zip));
        let made = match kept {
            Some(kept) => {
                say_reused(&kept, local_dir);
                Ok(kept.size)
            }
            None => match clear_slot_but(&slot, &[LOCK_FILE, VOLUMES_FILE]) {
                Ok(()) => {
                    let entries = volume.entries;
                    build_kept(&slot, &source, local_dir, &name, entries, fp.clone()).await
                }
                Err(e) => Err(e),
            },
        };
        let size = match made {
            Ok(size) => size,
            Err(e) => {
                result = Err(e);
                break;
            }
        };
        zipped += size;
        let up = match session().await {
            Ok((client, auth)) => {
                let files = std::slice::from_ref(&zip);
                upload_files_report(&client, &auth, files, Some(folder), opts, json).await
            }
            Err(e) => Err(e),
        };
        let up = match up {
            Ok(up) => up,
            Err(e) => {
                left = Some((zip, size));
                result = Err(e);
                break;
            }
        };
        add_sums(&mut sums, &up.summary);
        if let Err(e) = up.result {
            left = Some((zip, size));
            result = Err(e);
            break;
        }
        finished += 1;
        // Written down only if the cloud has this very zip, not another
        // left alone (`--on-conflict skip`).
        let entry = up.entries.last();
        let ids: Vec<u64> = entry
            .filter(|e| e["action"] != "differs")
            .and_then(|e| e["ids"].as_array())
            .map(|ids| ids.iter().filter_map(|id| id.as_u64()).collect())
            .unwrap_or_default();
        progress
            .done
            .retain(|d| d.name != name || d.folder != folder);
        if !ids.is_empty() {
            progress.done.push(DoneVolume {
                name,
                fingerprint: fp,
                folder,
                ids,
                size,
            });
        }
        // Then its place is freed for the next.
        let freed = progress
            .write(&slot)
            .and_then(|()| clear_slot_but(&slot, &[LOCK_FILE, VOLUMES_FILE]));
        if let Err(e) = freed {
            result = Err(e);
            break;
        }
    }
    let mut summary = serde_json::json!({
        "files": 0, "uploaded": 0, "updated": 0, "skipped": 0, "conflict": 0, "failed": 0,
        "bytes": 0,
    });
    if let Some(map) = summary.as_object_mut() {
        map.extend(sums);
        map.insert("files".into(), total.into());
        map.insert("not_done".into(), (total - finished).into());
        map.insert(
            "zip".into(),
            serde_json::json!({
                "local": left.as_ref().map(|(zip, _)| zip.display().to_string()),
                "size": zipped,
                "kept": left.is_some(),
                "volumes": total,
            }),
        );
    }
    crate::output::summary(summary);
    match &result {
        Ok(()) => {
            crate::info!("✓ {} is up in {} zips", local_dir.display(), total);
            if let Err(e) = remove_slot(&slot, lock) {
                crate::warn!("  ⚠ {} couldn't be cleaned up ({})", slot.display(), e);
            }
        }
        Err(_) => {
            crate::warn!("  ⚠ {} of {} zips are up", finished, total);
            match &left {
                Some((zip, size)) => say_kept(zip, *size),
                None => {
                    crate::warn!("  Run the same `o2cloud upload-zip` again to carry on from there")
                }
            }
        }
    }
    result
}

/// Add the numbers of `more` to those of `sums`.
fn add_sums(sums: &mut serde_json::Map<String, serde_json::Value>, more: &serde_json::Value) {
    for (key, n) in more.as_object().into_iter().flatten() {
        let before = sums.get(key).and_then(|v| v.as_u64()).unwrap_or(0);
        sums.insert(key.clone(), (before + n.as_u64().unwrap_or(0)).into());
    }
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

    async fn prepare_zip_in(store: &Path, dir: &Path) -> Result<PreparedZip, O2Error> {
        match prepare_in(store, dir, None).await? {
            Prepared::One(zip) => Ok(zip),
            Prepared::Volumes(_) => panic!("volumes without limits"),
        }
    }

    #[test]
    fn test_split_entries() {
        let e = |name: &str, size: u64| ZipEntry {
            path: PathBuf::from(name),
            name: name.into(),
            size,
            mtime_ns: 0,
            mode: 0,
        };
        let names = |groups: &[Vec<ZipEntry>]| -> Vec<Vec<String>> {
            groups
                .iter()
                .map(|g| g.iter().map(|e| e.name.clone()).collect())
                .collect()
        };
        let all = vec![
            e("a", 400),
            e("b", 400),
            e("big", 9000),
            e("c", 1),
            e("d", 1),
        ];
        let groups = split_entries(all.clone(), 1400);
        // In order; one too large alone; no file lost.
        assert_eq!(
            names(&groups),
            vec![vec!["a", "b"], vec!["big"], vec!["c", "d"]]
        );
        // A change at the end leaves the first ones as they were.
        let mut more = all;
        more.push(e("e", 1300));
        assert_eq!(names(&split_entries(more, 1400))[..3], names(&groups)[..]);
        assert!(split_entries(Vec::new(), 10).is_empty());
    }

    #[test]
    fn test_most_in_zip_is_never_too_little() {
        // Files that don't compress, deflated, and many tiny ones with
        // long names: the zip is no larger than what was reckoned.
        let d = tmp("most");
        let src = d.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let noise: Vec<u8> = (0..3_000_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        std::fs::write(src.join("noise.bin"), &noise).unwrap();
        for i in 0..200 {
            std::fs::write(src.join(format!("{}{i}.txt", "n".repeat(150))), [i as u8]).unwrap();
        }
        let entries = zip_entries(&src).unwrap();
        let most: u64 = entries.iter().map(most_in_zip).sum();
        let size = build_zip(&src, &d.join("out.zip")).unwrap();
        assert!(size > 3_000_000 && size <= most, "{size} > {most}");
        std::fs::remove_dir_all(&d).unwrap();
    }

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
