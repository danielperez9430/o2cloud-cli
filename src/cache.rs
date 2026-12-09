//! A local copy of the account's file list, so commands that need every
//! file don't list the whole account each time (one request per 1,000
//! files). `O2Client::get_all_media` keeps it up to date with the
//! server's change log (`/sapi/profile/changes`), which reports every file
//! added, changed, moved or deleted since a point in time.
//!
//! It is two files, so that what most commands check (whether uploads
//! are still pending) doesn't read a list of hundreds of thousands of
//! files, and a run that changed nothing writes nothing:
//! - `media-cache.json`, the state: account, cursor, pending uploads;
//! - `media-list.json`, the files, in listing order, one row each.
//!
//! Both carry the same `generation`, set when the list is written: a list
//! that doesn't match the state (another run wrote one in between) isn't
//! used, and everything is listed again.
//!
//! The files hold file names, so they get the same permissions as the
//! session file, and `logout` deletes them. `O2CLOUD_CACHE=0` turns it off.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::api::MediaItem;

/// Bumped when the format changes; an older file is ignored (2: files
/// carry `modificationdate`; 3: `uploaded`; 4: two files, rows).
const VERSION: u32 = 4;

/// After this long the whole account is listed again, in case the change
/// log ever missed something.
pub const MAX_AGE_SECS: u64 = 7 * 24 * 3600;

/// The state of the cache: everything but the files.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MediaCache {
    version: u32,
    /// Whose files these are (the phone number of the session).
    pub account: String,
    /// Which list of files goes with this state (see the module's doc).
    pub generation: u64,
    /// How many files the list holds.
    pub files: usize,
    /// Server time (Unix ms) up to which the change log has been applied.
    pub cursor: u64,
    /// When the whole account was last listed (Unix seconds).
    pub listed_at: u64,
    /// Files the change log reported but the server didn't return yet
    /// (a fresh upload can take a moment), asked for again next time,
    /// with when they were first reported (Unix seconds).
    #[serde(default)]
    pub pending: Vec<(u64, u64)>,
    /// What this CLI knows of files it uploaded that are still pending
    /// (name, folder, size, dates: what it sent). Listings show them
    /// until the server returns them, so a file shows up as soon as it's
    /// uploaded rather than 10–60 s later.
    #[serde(default)]
    pub provisional: Vec<CachedItem>,
}

/// The fields of a `MediaItem` the CLI uses, minus the download URL,
/// which expires: what this CLI sent of a file it uploaded.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CachedItem {
    pub id: u64,
    pub name: Option<String>,
    pub folderid: Option<u64>,
    pub size: Option<u64>,
    pub date: Option<u64>,
    /// When the file was added to the account (`MediaItem::uploaded`).
    #[serde(default)]
    pub uploaded: Option<u64>,
    pub creationdate: Option<u64>,
    pub modificationdate: Option<u64>,
}

impl MediaCache {
    pub fn new(account: &str, cursor: u64) -> Self {
        MediaCache {
            version: VERSION,
            account: account.to_string(),
            generation: 0,
            files: 0,
            cursor,
            listed_at: crate::config::now_unix(),
            pending: Vec::new(),
            provisional: Vec::new(),
        }
    }
}

/// A file of the list, written as a row (`[id, name, folder, size, date,
/// uploaded, created, modified]`): half the size of named fields, and
/// read without the server's lenient parsing.
type RowTuple = (
    u64,
    Option<String>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
);

struct Row<'a>(&'a MediaItem);

impl Serialize for Row<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let m = self.0;
        (
            m.id,
            &m.name,
            m.folderid,
            m.size,
            m.date,
            m.uploaded,
            m.creationdate,
            m.modificationdate,
        )
            .serialize(s)
    }
}

struct OwnedRow(MediaItem);

impl<'de> Deserialize<'de> for OwnedRow {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (id, name, folderid, size, date, uploaded, creationdate, modificationdate) =
            RowTuple::deserialize(d)?;
        Ok(OwnedRow(MediaItem {
            id,
            name,
            folderid,
            size,
            url: None,
            date,
            uploaded,
            creationdate,
            modificationdate,
        }))
    }
}

#[derive(Serialize)]
struct ListOut<'a> {
    version: u32,
    generation: u64,
    media: Vec<Row<'a>>,
}

#[derive(Deserialize)]
struct ListIn {
    version: u32,
    generation: u64,
    media: Vec<OwnedRow>,
}

/// Whether the cache is on (it is unless `O2CLOUD_CACHE` is `0`).
pub fn enabled() -> bool {
    std::env::var("O2CLOUD_CACHE").map_or(true, |v| v != "0")
}

/// `<cache dir>/o2cli/<name>`; with a profile, in `profiles/<profile>/`
/// there: each account its own. Movistar Cloud's, in `movistar/` inside:
/// a profile that changes service never reads the other's files.
fn file(name: &str) -> Option<PathBuf> {
    file_in(crate::service::current(), name)
}

fn file_in(service: crate::service::Service, name: &str) -> Option<PathBuf> {
    crate::testing::cache_dir().map(|d| {
        let dir = crate::config::with_profile(d.join("o2cli"));
        match service {
            crate::service::Service::O2 => dir.join(name),
            crate::service::Service::Movistar => dir.join("movistar").join(name),
        }
    })
}

const STATE: &str = "media-cache.json";
const LIST: &str = "media-list.json";

/// The state as this run last read or wrote it, so the checks a command
/// makes (`pending_count`, `provisional_ids`…) read the file once:
/// `None` not read yet, `Some(None)` read and nothing usable there.
static MEMO: Mutex<Option<Option<MediaCache>>> = Mutex::new(None);

fn memo() -> std::sync::MutexGuard<'static, Option<Option<MediaCache>>> {
    MEMO.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_state() -> Option<MediaCache> {
    let json = std::fs::read(file(STATE)?).ok()?;
    serde_json::from_slice::<MediaCache>(&json)
        .ok()
        .filter(|c| c.version == VERSION)
}

/// The state of `account`'s cache, unless there is none, it is
/// unreadable, from another version or account, or older than
/// `MAX_AGE_SECS`. As this run last saw it.
pub fn load(account: &str) -> Option<MediaCache> {
    let mut memo = memo();
    if memo.is_none() {
        *memo = Some(read_state());
    }
    let cache = memo.as_ref()?.as_ref()?;
    let fresh = crate::config::now_unix().saturating_sub(cache.listed_at) < MAX_AGE_SECS;
    (cache.account == account && fresh).then(|| cache.clone())
}

/// `load`, from the file as it is now: before updating the cache, which
/// another run may have done meanwhile.
pub fn load_fresh(account: &str) -> Option<MediaCache> {
    *memo() = None;
    load(account)
}

/// The files of `cache`, in listing order, unless the list is missing,
/// unreadable or not the one that goes with it.
pub fn load_media(cache: &MediaCache) -> Option<Vec<MediaItem>> {
    let json = std::fs::read(file(LIST)?).ok()?;
    let list: ListIn = serde_json::from_slice(&json).ok()?;
    drop(json);
    (list.version == VERSION && list.generation == cache.generation)
        .then(|| list.media.into_iter().map(|r| r.0).collect())
}

/// Save `cache` and its files (in listing order), under a new generation.
/// The cache is only a speed-up, so failing to save it isn't an error.
pub fn save(cache: &mut MediaCache, media: &[MediaItem]) {
    // Any number another run won't pick at the same time.
    cache.generation = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
        ^ u64::from(std::process::id());
    cache.files = media.len();
    let list = ListOut {
        version: VERSION,
        generation: cache.generation,
        media: media.iter().map(Row).collect(),
    };
    // The list first: a state is never saved before its list.
    if serde_json::to_vec(&list).is_ok_and(|json| write(LIST, &json)) {
        save_state(cache);
    }
}

/// Save `cache` (its list of files is unchanged).
pub fn save_state(cache: &MediaCache) {
    if serde_json::to_vec(cache).is_ok_and(|json| write(STATE, &json)) {
        *memo() = Some(Some(cache.clone()));
    }
}

/// Write `json` to the cache file `name`, through a temporary file, so a
/// reader never sees half of it.
fn write(name: &str, json: &[u8]) -> bool {
    let Some(path) = file(name) else { return false };
    let Some(dir) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    if crate::config::write_private(&tmp, json).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(&tmp);
    false
}

/// Note files just uploaded to `account` (as sent): listings can take a
/// minute to include them, so the next update of the cache asks for them
/// by ID (see `pending`) and lists them meanwhile as uploaded (see
/// `provisional`). Nothing is noted without a cache; the next full
/// listing will do.
pub fn note_uploaded(account: &str, items: &[CachedItem]) {
    note_recent(account, items, crate::config::now_unix());
    if !enabled() || account.is_empty() || items.is_empty() {
        return;
    }
    // From the file, not this run's copy: another run may have saved
    // since, and its changes are kept.
    let Some(mut cache) = load_fresh(account) else {
        return;
    };
    if note(&mut cache, items, crate::config::now_unix()) {
        save_state(&cache);
    }
}

/// Into `new` (a cache made from a full listing, `media`), what `old` was
/// still waiting for that `media` doesn't have: uploads of the last
/// `PENDING_FOR_SECS`, so they are still waited for and listed as sent.
pub fn carry_pending(old: &MediaCache, new: &mut MediaCache, media: &[MediaItem], now: u64) {
    let listed: std::collections::HashSet<u64> = media.iter().map(|m| m.id).collect();
    new.pending = old
        .pending
        .iter()
        .filter(|(id, first)| {
            !listed.contains(id) && now.saturating_sub(*first) < crate::api::PENDING_FOR_SECS
        })
        .copied()
        .collect();
    let pending = pending_ids(new);
    new.provisional = old
        .provisional
        .iter()
        .filter(|p| pending.contains(&p.id))
        .cloned()
        .collect();
}

/// `note_uploaded` on a loaded cache; whether anything was added. A file
/// the list already has is dropped from the provisional ones when the
/// list is read (see `with_provisional`).
fn note(cache: &mut MediaCache, items: &[CachedItem], now: u64) -> bool {
    let mut known: std::collections::HashSet<u64> =
        cache.pending.iter().map(|(id, _)| *id).collect();
    let mut added = false;
    for item in items {
        if known.insert(item.id) {
            cache.pending.push((item.id, now));
            cache.provisional.push(item.clone());
            added = true;
        }
    }
    // By ID, as `update_cache` keeps them.
    cache.pending.sort_unstable();
    added
}

/// The order listings show files in: by name, ignoring case (each name's
/// exact form, then its ID, break ties).
pub fn listing_key(m: &MediaItem) -> (String, &str, u64) {
    let name = m.name.as_deref().unwrap_or("");
    (name.to_lowercase(), name, m.id)
}

/// Put `media` in listing order.
pub fn sort(media: &mut [MediaItem]) {
    media.sort_by_cached_key(|m| {
        let (lower, name, id) = listing_key(m);
        (lower, name.to_string(), id)
    });
}

/// Insert `items` into `media` (in listing order) where they go: each in
/// its place when they are few, all at the end and sorted once when they
/// are many (an insertion moves half the list).
pub fn insert_sorted(media: &mut Vec<MediaItem>, items: Vec<MediaItem>) {
    if items.len() > 64 {
        media.extend(items);
        sort(media);
        return;
    }
    for item in items {
        let at = {
            let key = listing_key(&item);
            media.partition_point(|m| listing_key(m) < key)
        };
        media.insert(at, item);
    }
}

/// `media` (from the list) with the files this CLI uploaded that the
/// server doesn't return yet, as sent, unless the list has them already.
pub fn with_provisional(cache: &MediaCache, mut media: Vec<MediaItem>) -> Vec<MediaItem> {
    let mut pending: std::collections::HashSet<u64> =
        cache.pending.iter().map(|(id, _)| *id).collect();
    if cache.provisional.iter().all(|p| !pending.contains(&p.id)) {
        return media;
    }
    // One pass over the list for what it has already.
    for m in &media {
        pending.remove(&m.id);
    }
    let add = cache
        .provisional
        .iter()
        .filter(|p| pending.contains(&p.id))
        .map(MediaItem::from_cached)
        .collect();
    insert_sorted(&mut media, add);
    media
}

/// How many files the cache of `account` is still waiting for the server
/// to return without knowing what they are (0 without a cache). Files
/// this CLI uploaded aren't counted: it lists them as uploaded.
pub fn pending_count(account: &str) -> usize {
    if !enabled() || account.is_empty() {
        return 0;
    }
    load(account).map_or(0, |c| unknown_pending(&c))
}

fn unknown_pending(cache: &MediaCache) -> usize {
    let provisional: std::collections::HashSet<u64> =
        cache.provisional.iter().map(|p| p.id).collect();
    cache
        .pending
        .iter()
        .filter(|(id, _)| !provisional.contains(id))
        .count()
}

/// The IDs still waited for, to look up (thousands, after a big upload:
/// a scan of the list for each would be quadratic).
fn pending_ids(cache: &MediaCache) -> std::collections::HashSet<u64> {
    cache.pending.iter().map(|(id, _)| *id).collect()
}

/// The IDs of files uploaded by this CLI that the server doesn't list yet.
pub fn provisional_ids(account: &str) -> Vec<u64> {
    if !enabled() || account.is_empty() {
        return Vec::new();
    }
    load(account).map_or_else(Vec::new, |c| {
        let pending = pending_ids(&c);
        c.provisional
            .iter()
            .filter(|p| pending.contains(&p.id))
            .map(|p| p.id)
            .collect()
    })
}

/// Whether this CLI uploaded to `folder_id` files the server doesn't
/// list yet.
pub fn provisional_in(account: &str, folder_id: u64) -> bool {
    if !enabled() || account.is_empty() {
        return false;
    }
    load(account).is_some_and(|c| {
        let pending = pending_ids(&c);
        c.provisional
            .iter()
            .any(|p| p.folderid == Some(folder_id) && pending.contains(&p.id))
    })
}

/// How long an upload stays in the list of recent ones: well beyond the
/// 10–60 s the server takes to list it.
const RECENT_SECS: u64 = 600;

/// A file this CLI uploaded in the last `RECENT_SECS`, kept apart from the
/// cache so that it's known even without one (first use, an old cache,
/// `O2CLOUD_CACHE=0`).
#[derive(Serialize, Deserialize, Clone)]
struct Recent {
    account: String,
    at: u64,
    item: CachedItem,
}

/// `<cache dir>/o2cli/recent-uploads.json`
const RECENT: &str = "recent-uploads.json";

fn recent_path() -> Option<PathBuf> {
    file(RECENT)
}

fn load_recent(now: u64) -> Vec<Recent> {
    recent_path()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|j| serde_json::from_slice::<Vec<Recent>>(&j).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| now.saturating_sub(r.at) < RECENT_SECS)
        .collect()
}

/// Add `items`, just uploaded to `account`, to the recent uploads.
fn note_recent(account: &str, items: &[CachedItem], now: u64) {
    if account.is_empty() || items.is_empty() {
        return;
    }
    let Some(path) = recent_path() else { return };
    let Some(dir) = path.parent() else { return };
    let mut recent = load_recent(now);
    recent.extend(items.iter().map(|i| Recent {
        account: account.to_string(),
        at: now,
        item: i.clone(),
    }));
    let Ok(json) = serde_json::to_vec(&recent) else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!("recent-uploads.{}.tmp", std::process::id()));
    if crate::config::write_private(&tmp, &json).is_err() || std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The files this CLI uploaded to `folder_id` of `account` in the last
/// few minutes (as sent), with when (Unix seconds). Some may have been
/// deleted since: the change log says which.
pub fn recent_in(account: &str, folder_id: u64) -> Vec<(u64, CachedItem)> {
    load_recent(crate::config::now_unix())
        .into_iter()
        .filter(|r| r.account == account && r.item.folderid == Some(folder_id))
        .map(|r| (r.at, r.item))
        .collect()
}

/// Delete the cache, if there is one.
pub fn clear() -> std::io::Result<()> {
    *memo() = None;
    // Both services': a logout doesn't know which one the files are of.
    let o2 = clear_in(crate::service::Service::O2);
    clear_in(crate::service::Service::Movistar).and(o2)
}

fn clear_in(service: crate::service::Service) -> std::io::Result<()> {
    let file = |name: &str| file_in(service, name);
    let gone = |p: Option<PathBuf>| match p.map(std::fs::remove_file) {
        Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    // What a run cut short left half-written.
    if let Some(dir) = file(STATE).as_deref().and_then(std::path::Path::parent) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("media-") && name.ends_with(".tmp") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let recent = gone(file(RECENT));
    let list = gone(file(LIST));
    gone(file(STATE)).and(list).and(recent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_many_pending_uploads_are_looked_up_quickly() {
        // After a big upload, tens of thousands of files are waited for:
        // each one looked up in a set, not by a scan of the list.
        let n = 50_000u64;
        let mut old = MediaCache::new("a", 0);
        old.pending = (1..=n).map(|id| (id, 100)).collect();
        old.provisional = (1..=n).map(item).collect();
        let started = std::time::Instant::now();
        let mut new = MediaCache::new("a", 0);
        carry_pending(&old, &mut new, &[], 150);
        assert_eq!(new.provisional.len() as u64, n);
        assert_eq!(unknown_pending(&new), 0);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    fn item(id: u64) -> CachedItem {
        CachedItem {
            id,
            name: Some(format!("f{id}.txt")),
            folderid: Some(9),
            size: Some(3),
            date: Some(1),
            uploaded: Some(1),
            creationdate: Some(1),
            modificationdate: Some(1),
        }
    }

    fn media(id: u64, name: &str) -> MediaItem {
        MediaItem::from_cached(&CachedItem {
            name: Some(name.to_string()),
            ..item(id)
        })
    }

    #[test]
    fn test_carry_pending() {
        let now = 10_000;
        let mut old = MediaCache::new("a", 0);
        // 1: just uploaded, not listed; 2: listed now; 3: long ago.
        old.pending = vec![
            (1, now - 5),
            (2, now - 5),
            (3, now - crate::api::PENDING_FOR_SECS),
        ];
        old.provisional = vec![item(1), item(2), item(3)];
        let listed = vec![MediaItem::from_cached(&item(2))];
        let mut new = MediaCache::new("a", 0);
        carry_pending(&old, &mut new, &listed, now);
        assert_eq!(new.pending, vec![(1, now - 5)]);
        assert_eq!(new.provisional, vec![item(1)]);
    }

    #[test]
    fn test_note_uploaded_is_provisional() {
        let mut cache = MediaCache::new("600", 0);
        // A new file is noted both as pending and as what was sent, once.
        assert!(note(&mut cache, &[item(2)], 50));
        assert_eq!(cache.pending, vec![(2, 50)]);
        assert_eq!(cache.provisional, vec![item(2)]);
        assert!(!note(&mut cache, &[item(2)], 60));
        // Uploaded here: not waited for. Reported by the change log only:
        // waited for.
        assert_eq!(unknown_pending(&cache), 0);
        cache.pending.push((3, 70));
        assert_eq!(unknown_pending(&cache), 1);
    }

    #[test]
    fn test_provisional_listed_in_order_once() {
        let mut cache = MediaCache::new("600", 0);
        let list = vec![media(1, "a.txt"), media(4, "C.txt")];
        // Nothing provisional: the list as it is.
        assert_eq!(with_provisional(&cache, list.clone()), list);
        note(
            &mut cache,
            &[
                CachedItem {
                    name: Some("b.txt".into()),
                    ..item(5)
                },
                // Already in the list (the server returned it since).
                CachedItem {
                    name: Some("C.txt".into()),
                    ..item(4)
                },
            ],
            1,
        );
        let ids: Vec<u64> = with_provisional(&cache, list.clone())
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, vec![1, 5, 4]);
        // No longer pending: not shown as sent.
        cache.pending.clear();
        assert_eq!(with_provisional(&cache, list.clone()), list);
    }

    #[test]
    fn test_listing_order() {
        let mut v = vec![media(3, "b"), media(2, "B"), media(1, "a"), media(9, "B")];
        sort(&mut v);
        let ids: Vec<u64> = v.iter().map(|m| m.id).collect();
        assert_eq!(ids, vec![1, 2, 9, 3]);
        let mut many = v.clone();
        insert_sorted(&mut v, vec![media(5, "A"), media(8, "c"), media(4, "B")]);
        let ids: Vec<u64> = v.iter().map(|m| m.id).collect();
        assert_eq!(ids, vec![5, 1, 2, 4, 9, 3, 8]);
        // Many at once: the same order, sorted once.
        // Names that go between the others, not after them.
        let more: Vec<MediaItem> = (100..200).map(|i| media(i, &format!("a{i}"))).collect();
        insert_sorted(&mut many, more.clone());
        let mut one_by_one = v[..0].to_vec();
        one_by_one.extend(many.iter().filter(|m| m.id < 100).cloned());
        for m in more {
            insert_sorted(&mut one_by_one, vec![m]);
        }
        assert_eq!(many, one_by_one);
    }

    #[test]
    fn test_rows_round_trip() {
        let mut m = media(7, "x.jpg");
        m.size = None;
        let list = ListOut {
            version: VERSION,
            generation: 9,
            media: vec![Row(&m)],
        };
        let json = serde_json::to_string(&list).unwrap();
        assert_eq!(
            json,
            r#"{"version":4,"generation":9,"media":[[7,"x.jpg",9,null,1,1,1,1]]}"#
        );
        let back: ListIn = serde_json::from_str(&json).unwrap();
        assert_eq!((back.version, back.generation), (VERSION, 9));
        assert_eq!(back.media[0].0, m);
    }
}
