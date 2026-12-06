//! A mock O2 Cloud account, large, to time the CLI against it:
//!
//! ```text
//! cargo build --release --features bench
//! cargo run --release --example bench_server -- <dir> [files]
//! ```
//!
//! It writes a session into `<dir>` (`O2CLOUD_TEST_DIR`), prints the
//! server's address (`O2CLOUD_TEST_SERVER`) and serves until killed. Only
//! a binary built with `--features bench` (or a debug build) talks to it.
//!
//! The account: `files` files (300,000 by default) in 3,000 folders
//! (`/D000…/D029`, each with `/S000…/S099`), plus `/Mirror`, which
//! holds the 5,000 files `examples/bench.py` creates locally, as an upload left
//! them (same names, sizes and dates), for timing `upload-dir --update`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const PAGE: usize = 1000;
pub const MIRROR_FILES: usize = 5000;
/// The local files' modification date (Unix ms): `bench.py` sets the same.
pub const MIRROR_MTIME_MS: u64 = 1_700_000_000_000;

struct Account {
    folders: String,
    /// Whole-account pages by offset.
    pages: HashMap<usize, String>,
    /// Each folder's files.
    by_folder: HashMap<u64, String>,
    empty: String,
    next_id: AtomicU64,
}

struct Responder(Arc<Account>);

impl Respond for Responder {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let this = &self.0;
        let q: HashMap<String, String> = req.url.query_pairs().into_owned().collect();
        let action = q.get("action").map(String::as_str).unwrap_or("");
        let body =
            |s: &str| ResponseTemplate::new(200).set_body_raw(s.to_owned(), "application/json");
        match (req.url.path(), action) {
            ("/sapi/media/folder", "get") => body(&this.folders),
            ("/sapi/media", "get") => match q.get("folderid") {
                Some(f) => body(
                    f.parse()
                        .ok()
                        .and_then(|f: u64| this.by_folder.get(&f))
                        .unwrap_or(&this.empty),
                ),
                None => {
                    let offset: usize = q.get("offset").and_then(|o| o.parse().ok()).unwrap_or(0);
                    body(this.pages.get(&offset).unwrap_or(&this.empty))
                }
            },
            ("/sapi/profile/changes", _) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64;
                ResponseTemplate::new(200)
                    .set_body_json(json!({"requesttime": now, "responsetime": now, "data": {}}))
            }
            ("/sapi/media/folder", "save") | ("/sapi/upload", _) => {
                let id = this.next_id.fetch_add(1, Ordering::Relaxed);
                ResponseTemplate::new(200).set_body_json(json!({"id": id.to_string()}))
            }
            _ => ResponseTemplate::new(404),
        }
    }
}

fn build(files: usize) -> Account {
    let mut folders = vec![json!({"id": 1, "name": "/", "parentid": 0})];
    let mut leaf = Vec::new();
    let mut id = 10u64;
    for d in 0..30 {
        let top = id;
        folders.push(json!({"id": top, "name": format!("D{d:03}"), "parentid": 1}));
        id += 1;
        for s in 0..100 {
            folders.push(json!({"id": id, "name": format!("S{s:03}"), "parentid": top}));
            leaf.push(id);
            id += 1;
        }
    }
    // /Mirror, with 50 subfolders.
    let mirror = id;
    folders.push(json!({"id": mirror, "name": "Mirror", "parentid": 1}));
    id += 1;
    let mut mirror_dirs = Vec::new();
    for m in 0..50 {
        folders.push(json!({"id": id, "name": format!("m{m:02}"), "parentid": mirror}));
        mirror_dirs.push(id);
        id += 1;
    }

    let base = 1_600_000_000_000u64;
    let mut all: Vec<Value> = Vec::with_capacity(files + MIRROR_FILES);
    let mut by_folder: HashMap<u64, Vec<Value>> = HashMap::new();
    for i in 0..files {
        let folder = leaf[i % leaf.len()];
        let ext = ["jpg", "mp4", "heic", "pdf"][i % 4];
        let item = json!({
            "id": (100_000_000 + i).to_string(),
            "name": format!("IMG_{i:07}.{ext}"),
            "folder": folder,
            "size": 100_000 + (i as u64 * 7919) % 5_000_000,
            "date": base + i as u64 * 60_000,
            "uploaded": base + i as u64 * 60_000,
            "creationdate": base - (i as u64 % 1000) * 86_400_000,
            "modificationdate": base - (i as u64 % 1000) * 86_400_000,
        });
        by_folder.entry(folder).or_default().push(item.clone());
        all.push(item);
    }
    for i in 0..MIRROR_FILES {
        let folder = mirror_dirs[i % mirror_dirs.len()];
        let item = json!({
            "id": (900_000_000 + i).to_string(),
            "name": format!("f{i:05}.txt"),
            "folder": folder,
            "size": (i % 1000 + 1) as u64,
            "date": base,
            "uploaded": base,
            "creationdate": MIRROR_MTIME_MS,
            "modificationdate": MIRROR_MTIME_MS,
        });
        by_folder.entry(folder).or_default().push(item.clone());
        all.push(item);
    }
    let media = |items: &[Value]| json!({"data": {"media": items}}).to_string();
    let pages = all
        .chunks(PAGE)
        .enumerate()
        .map(|(n, chunk)| (n * PAGE, media(chunk)))
        .collect();
    Account {
        folders: json!({"data": {"folders": folders}}).to_string(),
        pages,
        by_folder: by_folder.iter().map(|(k, v)| (*k, media(v))).collect(),
        empty: media(&[]),
        next_id: AtomicU64::new(2_000_000_000),
    }
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().expect("usage: bench_server <dir> [files]"));
    let files: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(300_000);

    let config = dir.join("config").join("o2cli");
    std::fs::create_dir_all(&config).unwrap();
    let auth = json!({
        "validationkey": "bench-validationkey", "jsessionid": "bench-jsessionid",
        "platform": "web", "msisdn": "600000001", "device_id": "bench-device",
        "logged_in_at": 1_700_000_000u64,
    });
    std::fs::write(config.join("auth.json"), auth.to_string()).unwrap();

    let account = Arc::new(build(files));
    // Not recording requests: a run makes hundreds, with large bodies.
    let server = MockServer::builder()
        .disable_request_recording()
        .start()
        .await;
    Mock::given(wiremock::matchers::any())
        .respond_with(Responder(account))
        .mount(&server)
        .await;
    println!("{}", server.uri());
    // Serve until killed.
    std::future::pending::<()>().await;
}
