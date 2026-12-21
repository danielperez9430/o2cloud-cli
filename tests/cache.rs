//! The local copy of the file list (`src/cache.rs`) against a mock O2
//! Cloud: kept up to date from the change log, written only when that
//! changed something, and dropped when it doesn't hold together.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path, query_param};
use wiremock::{Mock, Request, ResponseTemplate};

const ROOT: u64 = 1;
const FOTOS: u64 = 2;

async fn account(o2: &O2) {
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT)]).await;
    o2.changes().await;
    o2.media(json!([
        {"id": "10", "name": "b.jpg", "folder": FOTOS, "size": 30, "date": 3u64},
        {"id": "11", "name": "a.jpg", "folder": FOTOS, "size": 10, "date": 2u64},
        {"id": "12", "name": "C.jpg", "folder": FOTOS, "size": 5, "date": 1u64},
    ]))
    .await;
}

fn names(o2: &O2) -> Vec<Value> {
    let out = o2.cmd().args(["ls", "/Fotos", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    json_out(&out)["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["kind"] == "file")
        .map(|f| f["name"].clone())
        .collect()
}

/// Requests that list the whole account: a page of every file, not one
/// folder's files nor files asked for by ID.
async fn full_listings(o2: &O2) -> usize {
    o2.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == "/sapi/media"
                && r.url.query().unwrap_or("").contains("action=get")
                && !r.url.query().unwrap_or("").contains("folderid")
                && !String::from_utf8_lossy(&r.body).contains("\"ids\"")
        })
        .count()
}

#[tokio::test]
async fn a_second_run_reads_the_change_log_and_writes_nothing() {
    let o2 = O2::start().await;
    account(&o2).await;
    assert_eq!(names(&o2), [json!("a.jpg"), json!("b.jpg"), json!("C.jpg")]);
    assert_eq!(full_listings(&o2).await, 1);
    let state = std::fs::read(o2.cache_file("media-cache.json")).unwrap();
    let list = std::fs::read(o2.cache_file("media-list.json")).unwrap();
    let rows: Value = serde_json::from_slice(&list).unwrap();
    assert_eq!(rows["media"].as_array().unwrap().len(), 3);

    // From the cache: the same files, no listing, and nothing written.
    assert_eq!(names(&o2), [json!("a.jpg"), json!("b.jpg"), json!("C.jpg")]);
    assert_eq!(full_listings(&o2).await, 1);
    assert_eq!(
        std::fs::read(o2.cache_file("media-cache.json")).unwrap(),
        state
    );
    assert_eq!(
        std::fs::read(o2.cache_file("media-list.json")).unwrap(),
        list
    );
}

#[tokio::test]
async fn changes_are_applied_in_listing_order() {
    let o2 = O2::start().await;
    account(&o2).await;
    names(&o2);
    let state = std::fs::read(o2.cache_file("media-cache.json")).unwrap();

    // 11 deleted, 13 added, 10 renamed: reported to a query from before
    // the change, and not to one from after it.
    Mock::given(method("GET"))
        .and(path("/sapi/profile/changes"))
        .respond_with(|req: &Request| {
            let from: u64 = req
                .url
                .query_pairs()
                .find(|(k, _)| k == "from")
                .and_then(|(_, v)| v.parse().ok())
                .unwrap();
            let data = if from < 9_000_000_000_000 - 60_000 {
                json!({"picture": {"N": [13], "U": ["10"], "D": [11]}})
            } else {
                json!({})
            };
            ResponseTemplate::new(200).set_body_json(json!({
                "requesttime": 9_000_000_000_000u64, "responsetime": 9_000_000_000_000u64,
                "data": data
            }))
        })
        .with_priority(1)
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get"))
        .and(body_string_contains("\"ids\""))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"media": [
                {"id": "13", "name": "B2.jpg", "folder": FOTOS, "size": 7, "date": 4u64},
                {"id": "10", "name": "z.jpg", "folder": FOTOS, "size": 30, "date": 5u64},
            ]}})),
        )
        .with_priority(1)
        .mount(&o2.server)
        .await;

    assert_eq!(
        names(&o2),
        [json!("B2.jpg"), json!("C.jpg"), json!("z.jpg")]
    );
    assert_eq!(full_listings(&o2).await, 1);
    assert_eq!(by_id(&o2).await, 1);
    // Saved, with the change log's time as where to start next.
    assert_ne!(
        std::fs::read(o2.cache_file("media-cache.json")).unwrap(),
        state
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(o2.cache_file("media-cache.json")).unwrap()).unwrap();
    assert_eq!(saved["cursor"], 9_000_000_000_000u64);
    assert_eq!(saved["files"], 3);
    // And read back as saved, with nothing more to apply.
    assert_eq!(
        names(&o2),
        [json!("B2.jpg"), json!("C.jpg"), json!("z.jpg")]
    );
    assert_eq!(by_id(&o2).await, 1);
}

async fn by_id(o2: &O2) -> usize {
    o2.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| String::from_utf8_lossy(&r.body).contains("\"ids\""))
        .count()
}

#[tokio::test]
async fn a_list_out_of_step_with_its_state_is_listed_again() {
    let o2 = O2::start().await;
    account(&o2).await;
    names(&o2);
    // Another run's list, say, written between this one's two files.
    let file = o2.cache_file("media-list.json");
    let mut list: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    list["generation"] = json!(1);
    list["media"] = json!([]);
    std::fs::write(&file, list.to_string()).unwrap();

    assert_eq!(names(&o2), [json!("a.jpg"), json!("b.jpg"), json!("C.jpg")]);
    assert_eq!(full_listings(&o2).await, 2);
    // Saved again, whole.
    let list: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(list["media"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn an_upload_shows_at_once_and_only_the_state_is_written() {
    let o2 = O2::start().await;
    account(&o2).await;
    names(&o2);
    let list = std::fs::read(o2.cache_file("media-list.json")).unwrap();
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .and(query_param("action", "save"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "20"})))
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get"))
        .and(body_string_contains("\"ids\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"media": []}})))
        .with_priority(1)
        .mount(&o2.server)
        .await;
    let f = write(&o2.local(), "new.jpg", b"0123456789");
    let out = o2
        .cmd()
        .args(["upload", f.to_str().unwrap(), "-f", "/Fotos", "-q"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    // Listed as sent while the server doesn't return it yet; the list of
    // files itself untouched.
    assert_eq!(
        names(&o2),
        [
            json!("a.jpg"),
            json!("b.jpg"),
            json!("C.jpg"),
            json!("new.jpg")
        ]
    );
    assert_eq!(
        std::fs::read(o2.cache_file("media-list.json")).unwrap(),
        list
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(o2.cache_file("media-cache.json")).unwrap()).unwrap();
    assert_eq!(saved["pending"][0][0], 20);
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// File 10 as the account lists it, asked for by ID.
async fn by_id_returns_10(o2: &O2) {
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get"))
        .and(body_string_contains("\"ids\""))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"media": [
                {"id": "10", "name": "b.jpg", "folder": FOTOS, "size": 30, "date": 3u64},
            ]}})),
        )
        .with_priority(1)
        .mount(&o2.server)
        .await;
}

#[tokio::test]
async fn a_change_reported_once_is_not_asked_for_again() {
    let o2 = O2::start().await;
    account(&o2).await;
    names(&o2);
    // The log reports file 10 (unchanged, as it turns out) to a query
    // from before `later`, and nothing to one from after it.
    let later = now_ms() + 3_600_000;
    Mock::given(method("GET"))
        .and(path("/sapi/profile/changes"))
        .respond_with(move |req: &Request| {
            let from: u64 = req
                .url
                .query_pairs()
                .find(|(k, _)| k == "from")
                .and_then(|(_, v)| v.parse().ok())
                .unwrap();
            let data = if from < later - 60_000 {
                json!({"picture": {"U": [10]}})
            } else {
                json!({})
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"requesttime": later, "responsetime": later, "data": data}))
        })
        .with_priority(1)
        .mount(&o2.server)
        .await;
    by_id_returns_10(&o2).await;
    let list = std::fs::read(o2.cache_file("media-list.json")).unwrap();
    names(&o2);
    names(&o2);
    // Asked for once; the list, the same, not written again.
    assert_eq!(by_id(&o2).await, 1);
    assert_eq!(full_listings(&o2).await, 1);
    assert_eq!(
        std::fs::read(o2.cache_file("media-list.json")).unwrap(),
        list
    );
}

#[tokio::test]
async fn an_upload_long_pending_but_returned_now_needs_no_full_listing() {
    let o2 = O2::start().await;
    account(&o2).await;
    names(&o2);
    // Noted as pending 20 minutes ago (an upload, then nothing since).
    let file = o2.cache_file("media-cache.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    state["pending"] = json!([[10, now_ms() / 1000 - 1200]]);
    std::fs::write(&file, state.to_string()).unwrap();
    by_id_returns_10(&o2).await;

    assert_eq!(names(&o2), [json!("a.jpg"), json!("b.jpg"), json!("C.jpg")]);
    assert_eq!(by_id(&o2).await, 1);
    assert_eq!(full_listings(&o2).await, 1);
    let state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(state["pending"], json!([]));
}

#[tokio::test]
async fn an_upload_never_returned_lists_everything_again() {
    let o2 = O2::start().await;
    account(&o2).await;
    names(&o2);
    let file = o2.cache_file("media-cache.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    state["pending"] = json!([[99, now_ms() / 1000 - 1200]]);
    std::fs::write(&file, state.to_string()).unwrap();
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get"))
        .and(body_string_contains("\"ids\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"media": []}})))
        .with_priority(1)
        .mount(&o2.server)
        .await;

    assert_eq!(names(&o2), [json!("a.jpg"), json!("b.jpg"), json!("C.jpg")]);
    assert_eq!(full_listings(&o2).await, 2);
}

#[tokio::test]
async fn a_cache_from_1_9_is_ignored_and_replaced() {
    let o2 = O2::start().await;
    account(&o2).await;
    let file = o2.cache_file("media-cache.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        json!({"version": 3, "account": "600000000", "cursor": now_ms(),
               "listed_at": now_ms() / 1000, "pending": [], "provisional": [],
               "media": [{"id": 50, "name": "old.jpg", "folderid": FOTOS, "size": 1,
                          "date": 1, "creationdate": 1, "modificationdate": 1}]})
        .to_string(),
    )
    .unwrap();
    assert_eq!(names(&o2), [json!("a.jpg"), json!("b.jpg"), json!("C.jpg")]);
    assert_eq!(full_listings(&o2).await, 1);
    let state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(state["version"], 4);
}

/// The change log answers `data` for the next requests (over any mock
/// of a lower `priority`: 1 is the highest).
async fn changes_with(o2: &O2, data: Value, priority: u8) {
    Mock::given(method("GET"))
        .and(path("/sapi/profile/changes"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "requesttime": now_ms(), "responsetime": now_ms(), "data": data
        })))
        .with_priority(priority)
        .mount(&o2.server)
        .await;
}

#[tokio::test]
async fn a_new_upload_stays_listed_when_everything_is_listed_again() {
    let o2 = O2::start().await;
    account(&o2).await;
    names(&o2);
    // Uploaded by this CLI a moment ago; no listing has it yet.
    let file = o2.cache_file("media-cache.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    state["pending"] = json!([[99, now_ms() / 1000]]);
    state["provisional"] = json!([{"id": 99, "name": "new.jpg", "folderid": FOTOS, "size": 7,
        "date": null, "creationdate": null, "modificationdate": null}]);
    std::fs::write(&file, state.to_string()).unwrap();

    // A share made meanwhile: the log has a link, which isn't a file.
    changes_with(&o2, json!({"link": {"N": [5]}}), 2).await;
    let listed = names(&o2);
    assert!(listed.contains(&json!("new.jpg")), "{listed:?}");
    assert_eq!(full_listings(&o2).await, 1, "no need to list everything");

    // Something it doesn't know: everything listed again, and the upload
    // still there and still waited for.
    changes_with(&o2, json!({"ebook": {"N": [6]}}), 1).await;
    let listed = names(&o2);
    assert!(listed.contains(&json!("new.jpg")), "{listed:?}");
    assert_eq!(full_listings(&o2).await, 2);
    let state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(state["pending"][0][0], 99, "{state}");
}

#[tokio::test]
async fn rm_finds_a_new_upload_typed_with_its_accents_apart() {
    let o2 = O2::start().await;
    account(&o2).await;
    // Uploaded by this CLI a moment ago as "café.txt"; no listing has it.
    let recent = o2.cache_file("recent-uploads.json");
    std::fs::create_dir_all(recent.parent().unwrap()).unwrap();
    let item = json!({"id": 99, "name": "caf\u{e9}.txt", "folderid": FOTOS, "size": 3,
        "date": null, "creationdate": null, "modificationdate": null});
    let at = now_ms() / 1000;
    // And "año.txt", kept with its accent apart.
    let other = json!({"id": 98, "name": "an\u{303}o.txt", "folderid": FOTOS, "size": 3,
        "date": null, "creationdate": null, "modificationdate": null});
    std::fs::write(
        &recent,
        json!([{"account": "600000000", "at": at, "item": item},
               {"account": "600000000", "at": at, "item": other}])
        .to_string(),
    )
    .unwrap();
    Mock::given(method("POST"))
        .and(path("/sapi/media/file"))
        .and(query_param("action", "delete"))
        .and(body_string_contains("99"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": "ok"})))
        .expect(1)
        .mount(&o2.server)
        .await;
    // Typed with the accent as a separate mark (as macOS may give it).
    let out = o2
        .cmd()
        .args(["rm", "/Fotos/cafe\u{301}.txt", "-y"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    Mock::given(method("POST"))
        .and(path("/sapi/media/file"))
        .and(query_param("action", "delete"))
        .and(body_string_contains("98"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": "ok"})))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["rm", "/Fotos/a\u{f1}o.txt", "-y"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
}

#[tokio::test]
async fn upload_again_right_away_finds_what_the_folder_doesnt_list_yet() {
    // Uploaded by this CLI a moment ago; the change log already had it, so
    // nothing is pending, but the folder's listing doesn't show it yet
    // (#113: a file's parts, sent again whole next to them).
    let o2 = O2::start().await;
    account(&o2).await;
    let recent = o2.cache_file("recent-uploads.json");
    std::fs::create_dir_all(recent.parent().unwrap()).unwrap();
    let item = json!({"id": 99, "name": "new.jpg", "folderid": FOTOS, "size": 10,
        "date": null, "creationdate": null, "modificationdate": null});
    std::fs::write(
        &recent,
        json!([{"account": "600000000", "at": now_ms() / 1000, "item": item}]).to_string(),
    )
    .unwrap();
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "20"})))
        .expect(0)
        .mount(&o2.server)
        .await;
    let f = write(&o2.local(), "new.jpg", b"0123456789");
    let out = o2
        .cmd()
        .args(["upload", f.to_str().unwrap(), "-f", "/Fotos", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["items"][0]["action"], "skipped", "{v}");
    assert_eq!(v["items"][0]["ids"], json!([99]), "{v}");
}
