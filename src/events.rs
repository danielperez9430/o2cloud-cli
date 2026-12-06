//! Events of a transfer for programs (see `output` and `docs/SCHEMA.md`):
//! each file done (`item`, in `--format json` too), and as it happens in
//! `--format jsonl`, `progress`, `retry`, `waiting` and `phase`. This
//! module tracks the file being transferred (its progress and SHA-256);
//! `output` writes.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

const PROGRESS_EVERY: Duration = Duration::from_millis(250);

static ON: AtomicBool = AtomicBool::new(false);

/// Events are on: the output is for a program.
pub fn enable() {
    ON.store(true, Ordering::Relaxed);
}

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// An event, to `output`: `item` an item, `start` the run's start (with
/// `files`, `bytes`), `summary` fields of the summary; the rest are
/// events of `--format jsonl` only.
pub fn emit(event: &str, fields: serde_json::Value) {
    if !on() {
        return;
    }
    match event {
        "item" => crate::output::item(&fields),
        "start" => crate::output::start(fields["files"].as_u64(), fields["bytes"].as_u64()),
        "summary" => crate::output::summary(fields),
        _ => crate::output::event(event, fields),
    }
}

/// A `retry` event's fields: `reason` (`busy`, `server`, `connection`,
/// `validating`, `outage`), `attempt`, `wait_ms`, `status`, `sapi_code`.
pub fn retry_fields(
    reason: &str,
    attempt: impl Into<u64>,
    wait: Option<Duration>,
    status: Option<u16>,
    sapi_code: Option<&str>,
) -> serde_json::Value {
    serde_json::json!({
        "reason": reason,
        "attempt": attempt.into(),
        "wait_ms": wait.map(|w| w.as_millis() as u64),
        "status": status,
        "sapi_code": sapi_code,
    })
}

/// The file a transfer future is working on, for `progress` events and
/// its SHA-256 (see `track`).
pub struct FileProgress {
    /// `{"local": …}` (absolute) or `{"rel": …}`: how `progress` names it,
    /// as the file's item does.
    key: serde_json::Value,
    size: AtomicU64,
    moved: AtomicU64,
    last: Mutex<Instant>,
    /// The SHA-256 of what was read to be sent, while it is all of the
    /// file in order; `None` once a part wasn't sent (already there).
    hash: Mutex<Option<(Sha256, u64)>>,
}

tokio::task_local! {
    static FILE: Arc<FileProgress>;
}

/// Run `work` as the transfer of the file `key` names: the bytes the API
/// layer moves meanwhile are its progress, and what an upload reads is
/// hashed.
pub async fn track<F: std::future::Future>(
    key: serde_json::Value,
    size: u64,
    work: F,
) -> F::Output {
    if !on() {
        return work.await;
    }
    let file = Arc::new(FileProgress {
        key,
        size: AtomicU64::new(size),
        moved: AtomicU64::new(0),
        last: Mutex::new(Instant::now()),
        hash: Mutex::new(Some((Sha256::new(), 0))),
    });
    FILE.scope(file, work).await
}

fn with_file<T>(f: impl FnOnce(&FileProgress) -> T) -> Option<T> {
    FILE.try_with(|file| f(file)).ok()
}

/// The tracked file, to hand to code that runs outside this task: an
/// upload's body is read by the HTTP client's own task, where `moved` and
/// `hash` wouldn't find it.
pub fn current() -> Option<Arc<FileProgress>> {
    FILE.try_with(Arc::clone).ok()
}

impl FileProgress {
    /// `bytes` of this file read to be sent: hashed, and its progress.
    pub fn sent(&self, bytes: &[u8]) {
        if let Some((hasher, n)) = self.hash.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            hasher.update(bytes);
            *n += bytes.len() as u64;
        }
        self.progress(bytes.len() as u64);
    }

    fn progress(&self, n: u64) {
        let moved = self.moved.fetch_add(n, Ordering::Relaxed) + n;
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.elapsed() < PROGRESS_EVERY {
            return;
        }
        *last = Instant::now();
        let mut event = self.key.clone();
        event["bytes"] = moved.into();
        event["size"] = self.size.load(Ordering::Relaxed).into();
        emit("progress", event);
    }
}

/// The size of the file being tracked, once known.
pub fn set_size(size: u64) {
    with_file(|file| file.size.store(size, Ordering::Relaxed));
}

/// `n` bytes of the tracked file moved: a `progress` event, if it's time.
pub fn moved(n: u64) {
    with_file(|file| file.progress(n));
}

/// Bytes of the tracked file read to be uploaded (in this task).
#[cfg(test)]
pub fn hash(bytes: &[u8]) {
    with_file(|file| {
        if let Some((hasher, n)) = file.hash.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            hasher.update(bytes);
            *n += bytes.len() as u64;
        }
    });
}

/// Where the tracked file stood (hash and progress) before a piece.
pub struct Snapshot {
    hash: Option<(Sha256, u64)>,
    moved: u64,
}

/// The hash and progress so far, to go back to if a piece is sent again.
pub fn hash_snapshot() -> Option<Snapshot> {
    with_file(|file| Snapshot {
        hash: file.hash.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        moved: file.moved.load(Ordering::Relaxed),
    })
}

/// Back to `snapshot` before a piece is sent again, so it isn't hashed or
/// counted twice.
pub fn hash_restore(snapshot: &Option<Snapshot>) {
    if let Some(snap) = snapshot {
        with_file(|file| {
            *file.hash.lock().unwrap_or_else(|e| e.into_inner()) = snap.hash.clone();
            file.moved.store(snap.moved, Ordering::Relaxed);
        });
    }
}

/// Part of the file wasn't sent (it was already there): no hash of it.
pub fn hash_gap() {
    with_file(|file| *file.hash.lock().unwrap_or_else(|e| e.into_inner()) = None);
}

/// The SHA-256 of the tracked file, if all `size` bytes were read to be
/// sent in this run.
pub fn sha256(size: u64) -> Option<String> {
    with_file(|file| {
        let hash = file.hash.lock().unwrap_or_else(|e| e.into_inner());
        match hash.as_ref() {
            Some((hasher, n)) if *n == size && size > 0 => Some(
                hasher
                    .clone()
                    .finalize()
                    .iter()
                    .map(|b| format!("{:02x}", b))
                    .collect(),
            ),
            _ => None,
        }
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_track_hash() {
        enable();
        let sha = track(serde_json::json!({"name": "x"}), 6, async {
            hash(b"abc");
            let snap = hash_snapshot();
            hash(b"zzz"); // a piece sent, then turned away…
            hash_restore(&snap);
            hash(b"def"); // …and sent again
            sha256(6)
        })
        .await;
        // sha256("abcdef")
        assert_eq!(
            sha.as_deref(),
            Some("bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721")
        );
        let gap = track(serde_json::json!({"name": "y"}), 3, async {
            hash_gap();
            hash(b"abc");
            sha256(3)
        })
        .await;
        assert_eq!(gap, None);
        // Outside a tracked file nothing happens.
        hash(b"abc");
        assert_eq!(sha256(3), None);
    }
}
