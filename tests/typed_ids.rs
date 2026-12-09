//! `file:<id>`, `folder:<id>` and `link:<id>` against a mock O2 Cloud: a
//! folder and a file can have the same ID, and a plain number is taken for
//! the folder first; a typed ID names only its kind, or nothing (#108).
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::json;
use wiremock::matchers::{body_partial_json, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const ROOT: u64 = 1;
/// The folder /Fotos, and a file in it with the same ID.
const SAME: u64 = 5;

async fn account(o2: &O2) {
    o2.folders(&[(ROOT, "/", 0), (SAME, "Fotos", ROOT)]).await;
    o2.media(
        json!([{"id": SAME.to_string(), "name": "a.jpg", "folderid": SAME,
                 "size": 3, "mediatype": "picture",
                 "url": format!("{}/dl/6", o2.server.uri())},
                // Named like a typed ID: reached by its path only.
                {"id": "6", "name": "file:77", "folderid": ROOT, "size": 3,
                 "url": format!("{}/dl/6", o2.server.uri())}]),
    )
    .await;
    o2.changes().await;
    Mock::given(method("GET"))
        .and(path("/dl/6"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"abc".to_vec()))
        .mount(&o2.server)
        .await;
    for (p, action) in [
        ("/sapi/media/file", "delete"),
        ("/sapi/media", "delete"),
        ("/sapi/media/folder", "softdelete"),
    ] {
        Mock::given(method("POST"))
            .and(path(p))
            .and(query_param("action", action))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": "ok"})))
            .mount(&o2.server)
            .await;
    }
}

/// The deletions asked for: of files, and of folders.
async fn deletions(o2: &O2) -> (usize, usize) {
    let asked = o2.requests().await;
    let files = asked
        .iter()
        .filter(|r| r.contains("action=delete") && !r.contains("/sapi/link"))
        .count();
    let folders = asked
        .iter()
        .filter(|r| r.contains("action=softdelete"))
        .count();
    (files, folders)
}

#[tokio::test]
async fn rm_file_id_deletes_the_file_not_the_folder_with_its_id() {
    let o2 = O2::start().await;
    account(&o2).await;
    let out = o2
        .cmd()
        .args(["rm", &format!("file:{SAME}"), "-y", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let item = &json_out(&out)["items"][0];
    assert_eq!(item["kind"], "file");
    assert_eq!(item["ids"], json!([SAME]));
    assert_eq!(item["path"], "/Fotos/a.jpg");
    assert_eq!(deletions(&o2).await, (1, 0));
    // That file asked for by its ID: the account isn't listed.
    let listings = o2
        .server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == "/sapi/media" && r.url.query().is_some_and(|q| q.contains("limit="))
        })
        .count();
    assert_eq!(listings, 0);
}

#[tokio::test]
async fn a_plain_id_is_the_folder_first() {
    let o2 = O2::start().await;
    account(&o2).await;
    // As before: the folder, which isn't empty, so nothing is deleted.
    let out = o2
        .cmd()
        .args(["rm", &SAME.to_string(), "-y"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("recursive"), "{}", stderr(&out));
    assert_eq!(deletions(&o2).await, (0, 0));
    // `folder:<id>` says it, with the same answer.
    let out = o2
        .cmd()
        .args(["rm", &format!("folder:{SAME}"), "-y"])
        .output()
        .unwrap();
    assert!(stderr(&out).contains("recursive"), "{}", stderr(&out));
    assert_eq!(deletions(&o2).await, (0, 0));
}

#[tokio::test]
async fn a_typed_id_of_nothing_deletes_nothing() {
    let o2 = O2::start().await;
    account(&o2).await;
    // No folder 9, and no file 1 (the root folder's ID): not found, and
    // no other kind or name is tried.
    for target in ["folder:9", "file:1", "file:77"] {
        let out = o2.cmd().args(["rm", target, "-y"]).output().unwrap();
        assert_eq!(out.status.code(), Some(3), "{target}: {}", stderr(&out));
    }
    let out = o2.cmd().args(["rm", "link:5", "-y"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(deletions(&o2).await, (0, 0));
}

#[tokio::test]
async fn a_new_upload_by_its_file_id_is_waited_for() {
    let o2 = O2::start().await;
    // Folder 900 exists (empty), and file 900 was just uploaded: the
    // account's listing doesn't have it yet, and asked for by ID it shows
    // up on the second try.
    o2.folders(&[(ROOT, "/", 0), (SAME, "Fotos", ROOT), (900, "Vacía", ROOT)])
        .await;
    let item = json!({"id": "900", "name": "new.jpg", "folderid": SAME, "size": 3});
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get"))
        .and(body_partial_json(json!({"data": {"ids": ["900"]}})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"media": []}})))
        .up_to_n_times(2)
        .with_priority(1)
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get"))
        .and(body_partial_json(json!({"data": {"ids": ["900"]}})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"media": [item]}})))
        .with_priority(2)
        .mount(&o2.server)
        .await;
    account(&o2).await;
    let out = o2
        .cmd()
        .args(["rm", "file:900", "-y", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let item = &json_out(&out)["items"][0];
    assert_eq!(item["kind"], "file");
    assert_eq!(item["ids"], json!([900]));
    assert_eq!(deletions(&o2).await, (1, 0));
}

#[tokio::test]
async fn mv_and_download_take_typed_ids() {
    let o2 = O2::start().await;
    account(&o2).await;
    // A destination must be a folder.
    let out = o2
        .cmd()
        .args(["mv", &format!("file:{SAME}"), "file:5"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let out = o2
        .cmd()
        .args(["mv", &format!("file:{SAME}"), "folder:77"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    // `download` takes files: a folder goes to `download-dir`.
    let out = o2
        .cmd()
        .args(["download", &format!("folder:{SAME}")])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("download-dir"), "{}", stderr(&out));
    // Not the file named `file:77` (it is reached by its path).
    let saved = o2.local().join("got");
    let out = o2
        .cmd()
        .args(["download", "file:77", "-o"])
        .arg(&saved)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(!saved.exists());
    let out = o2
        .cmd()
        .args(["download", "/file:77", "-o"])
        .arg(&saved)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(std::fs::read(&saved).unwrap(), b"abc");
    assert!(!o2
        .requests()
        .await
        .iter()
        .any(|r| r.contains("action=update") || r.contains("action=save")));
}

#[tokio::test]
async fn typed_ids_reach_files_by_id_and_paths_by_folder() {
    let o2 = O2::start().await;
    account(&o2).await;
    // The file with the folder's ID.
    let saved = o2.local().join("a.jpg");
    let out = o2
        .cmd()
        .args(["download", &format!("file:{SAME}"), "-o"])
        .arg(&saved)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(saved.exists());
    // A path from a folder given by its ID.
    let out = o2
        .cmd()
        .args(["rm", &format!("folder:{SAME}/a.jpg"), "-y", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["items"][0]["ids"], json!([SAME]));
    assert_eq!(deletions(&o2).await, (1, 0));
}

#[tokio::test]
async fn an_id_too_large_is_not_found_at_once() {
    let o2 = O2::start().await;
    account(&o2).await;
    let out = o2
        .cmd()
        .args(["rm", "file:99999999999999999999999", "-y"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    // Neither asked for by ID nor waited for.
    assert!(!o2
        .server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .any(|r| r.url.path() == "/sapi/media"));
    assert_eq!(deletions(&o2).await, (0, 0));
}
