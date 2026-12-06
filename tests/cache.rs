//! The local copy of the file list (`src/cache.rs`) against a mock O2
//! Cloud: kept up to date from the change log, written only when that
//! changed something, and dropped when it doesn't hold together.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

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
    json_out(&out)["files"]
        .as_array()
        .unwrap()
        .iter()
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

    // 11 deleted, 13 added, 10 renamed.
    Mock::given(method("GET"))
        .and(path("/sapi/profile/changes"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "requesttime": 9_000_000_000_000u64, "responsetime": 9_000_000_000_000u64,
            "data": {"picture": {"N": [13], "U": ["10"], "D": [11]}}
        })))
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
    // And read back as saved.
    assert_eq!(
        names(&o2),
        [json!("B2.jpg"), json!("C.jpg"), json!("z.jpg")]
    );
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
