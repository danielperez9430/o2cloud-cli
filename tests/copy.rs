//! `cp -r` against a mock O2 Cloud: the folders it creates, the files it
//! copies into them, what it refuses before touching anything, and the
//! copy so far going to the trash when a file fails.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{body_partial_json, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const ROOT: u64 = 1;
const SRC: u64 = 10;
const SUB: u64 = 11;
const DEST: u64 = 20;

/// `/src` (two files), `/src/sub` (one file), `/dest`, and a file
/// elsewhere that isn't copied.
async fn account(o2: &O2) {
    o2.folders(&[
        (ROOT, "/", 0),
        (SRC, "src", ROOT),
        (SUB, "sub", SRC),
        (DEST, "dest", ROOT),
    ])
    .await;
    o2.media(json!([
        {"type": "media", "mediatype": "file", "name": "a.txt", "id": 101, "folderid": SRC, "date": 1, "size": 3},
        {"type": "media", "mediatype": "file", "name": "b.txt", "id": 102, "folderid": SRC, "date": 1, "size": 4},
        {"type": "media", "mediatype": "file", "name": "c.txt", "id": 103, "folderid": SUB, "date": 1, "size": 5},
        {"type": "media", "mediatype": "file", "name": "other.txt", "id": 104, "folderid": DEST, "date": 1, "size": 6},
    ]))
    .await;
}

/// Creating folder `name` in `parent` answers `id`.
async fn creates(o2: &O2, name: &str, parent: u64, id: u64) {
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "save"))
        .and(body_partial_json(
            json!({"data": {"name": name, "parentid": parent}}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": id})))
        .mount(&o2.server)
        .await;
}

/// Copying file `source` answers `id`.
async fn copies(o2: &O2, source: u64, id: u64) {
    Mock::given(method("POST"))
        .and(path("/sapi/media/file"))
        .and(query_param("action", "copy"))
        .and(body_partial_json(json!({"data": {"id": source}})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"id": id}})))
        .mount(&o2.server)
        .await;
}

/// Anything else (the trash's folders, a deletion): fine, empty.
async fn fallbacks(o2: &O2) {
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .with_priority(10)
        .mount(&o2.server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .with_priority(10)
        .mount(&o2.server)
        .await;
}

/// The bodies of the requests to `path` with `action`.
async fn bodies(o2: &O2, at: &str, action: &str) -> Vec<Value> {
    o2.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == at
                && r.url
                    .query_pairs()
                    .any(|(k, v)| k == "action" && v == action)
        })
        .map(|r| serde_json::from_slice(&r.body).unwrap_or(Value::Null))
        .collect()
}

async fn writes(o2: &O2) -> usize {
    bodies(o2, "/sapi/media/folder", "save").await.len()
        + bodies(o2, "/sapi/media/file", "copy").await.len()
        + o2.requests()
            .await
            .iter()
            .filter(|r| r.contains("action=softdelete"))
            .count()
}

#[tokio::test]
async fn copies_the_folders_then_each_file_into_its_copy() {
    let o2 = O2::start().await;
    account(&o2).await;
    creates(&o2, "src", DEST, 30).await;
    creates(&o2, "sub", 30, 31).await;
    copies(&o2, 101, 201).await;
    copies(&o2, 102, 202).await;
    copies(&o2, 103, 203).await;
    fallbacks(&o2).await;

    let out = o2
        .cmd()
        .args(["cp", "-r", "/src", "/dest", "--format", "json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["summary"]["ids"], json!([30]));
    assert_eq!(v["summary"]["path"], "/dest/src");
    assert_eq!(v["summary"]["files"], 3);
    assert_eq!(v["summary"]["folders"], 2);
    assert_eq!(v["summary"]["bytes"], 12);
    let items = v["items"].as_array().unwrap();
    let copied: Vec<(&str, u64)> = items
        .iter()
        .filter(|i| i["action"] == "copied")
        .map(|i| (i["path"].as_str().unwrap(), i["folderid"].as_u64().unwrap()))
        .collect();
    assert_eq!(copied.len(), 3);
    assert!(copied.contains(&("/dest/src/a.txt", 30)));
    assert!(copied.contains(&("/dest/src/b.txt", 30)));
    assert!(copied.contains(&("/dest/src/sub/c.txt", 31)));

    // Each file into its folder's copy; the other file left alone.
    let mut sent: Vec<(u64, u64)> = bodies(&o2, "/sapi/media/file", "copy")
        .await
        .iter()
        .map(|b| {
            (
                b["data"]["id"].as_u64().unwrap(),
                b["data"]["parentid"].as_u64().unwrap(),
            )
        })
        .collect();
    sent.sort();
    assert_eq!(sent, vec![(101, 30), (102, 30), (103, 31)]);
    // Not O2 Cloud's own folder copy, which can leave the files out.
    assert!(bodies(&o2, "/sapi/media/folder", "copy").await.is_empty());
}

#[tokio::test]
async fn names_the_copy_with_name() {
    let o2 = O2::start().await;
    account(&o2).await;
    creates(&o2, "backup", DEST, 30).await;
    creates(&o2, "sub", 30, 31).await;
    for (s, d) in [(101, 201), (102, 202), (103, 203)] {
        copies(&o2, s, d).await;
    }
    fallbacks(&o2).await;
    let out = o2
        .cmd()
        .args(["cp", "-r", "/src", "/dest", "--name", "backup"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("/dest/backup/"), "{}", stderr(&out));
}

#[tokio::test]
async fn a_folder_needs_r() {
    let o2 = O2::start().await;
    account(&o2).await;
    fallbacks(&o2).await;
    let out = o2.cmd().args(["cp", "/src", "/dest"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("use -r"), "{}", stderr(&out));
    assert_eq!(writes(&o2).await, 0);
}

#[tokio::test]
async fn refuses_a_copy_into_itself_or_of_the_root() {
    let o2 = O2::start().await;
    account(&o2).await;
    fallbacks(&o2).await;
    for args in [
        ["cp", "-r", "/src", "/src"],
        ["cp", "-r", "/src", "/src/sub"],
        ["cp", "-r", "/", "/dest"],
    ] {
        let out = o2.cmd().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
    }
    assert_eq!(writes(&o2).await, 0);
}

#[tokio::test]
async fn a_folder_of_that_name_there_is_a_conflict() {
    let o2 = O2::start().await;
    o2.folders(&[
        (ROOT, "/", 0),
        (SRC, "src", ROOT),
        (DEST, "dest", ROOT),
        (21, "src", DEST),
    ])
    .await;
    o2.media(json!([])).await;
    fallbacks(&o2).await;
    let out = o2
        .cmd()
        .args(["cp", "-r", "/src", "/dest"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    assert!(stderr(&out).contains("--name"), "{}", stderr(&out));
    assert_eq!(writes(&o2).await, 0);
}

#[tokio::test]
async fn a_folder_it_cant_create_stops_it_before_anything() {
    // A folder O2 Cloud keeps with no name (made with only emoji) can't
    // be created again: said before the copy starts.
    let o2 = O2::start().await;
    o2.folders(&[
        (ROOT, "/", 0),
        (SRC, "src", ROOT),
        (SUB, "", SRC),
        (DEST, "dest", ROOT),
    ])
    .await;
    o2.media(json!([])).await;
    fallbacks(&o2).await;
    let out = o2
        .cmd()
        .args(["cp", "-r", "/src", "/dest"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("no name"), "{}", stderr(&out));
    assert_eq!(writes(&o2).await, 0);
}

#[tokio::test]
async fn too_deep_a_copy_is_refused() {
    // `/dest` 20 levels down, and `src` has a subfolder: 22 levels.
    let o2 = O2::start().await;
    let mut folders = vec![(ROOT, "/", 0), (SRC, "src", ROOT), (SUB, "sub", SRC)];
    let mut parent = ROOT;
    for i in 0..20u64 {
        folders.push((100 + i, "d", parent));
        parent = 100 + i;
    }
    o2.folders(&folders).await;
    o2.media(json!([])).await;
    fallbacks(&o2).await;
    let out = o2
        .cmd()
        .args(["cp", "-r", "/src", &parent.to_string()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("levels below the root"),
        "{}",
        stderr(&out)
    );
    assert_eq!(writes(&o2).await, 0);
}

#[tokio::test]
async fn a_failed_file_sends_the_copy_so_far_to_the_trash() {
    let o2 = O2::start().await;
    account(&o2).await;
    creates(&o2, "src", DEST, 30).await;
    creates(&o2, "sub", 30, 31).await;
    copies(&o2, 101, 201).await;
    copies(&o2, 102, 202).await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/file"))
        .and(query_param("action", "copy"))
        .and(body_partial_json(json!({"data": {"id": 103}})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": {"code": "MED-1032", "message": "Media not found"}
        })))
        .mount(&o2.server)
        .await;
    fallbacks(&o2).await;
    let out = o2
        .cmd()
        .args(["cp", "-r", "-j", "1", "/src", "/dest", "--format", "json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let v = json_out(&out);
    let message = v["error"]["message"].as_str().unwrap();
    assert!(message.contains("/dest/src/sub/c.txt"), "{message}");
    assert!(message.contains("moved to the trash"), "{message}");
    let trashed: Vec<String> = o2
        .requests()
        .await
        .into_iter()
        .filter(|r| r.contains("action=softdelete"))
        .collect();
    assert_eq!(trashed.len(), 1, "{trashed:?}");
    assert!(trashed[0].contains("id=30"), "{trashed:?}");
}

#[tokio::test]
async fn a_file_still_needs_no_r() {
    let o2 = O2::start().await;
    account(&o2).await;
    copies(&o2, 101, 201).await;
    fallbacks(&o2).await;
    let out = o2
        .cmd()
        .args([
            "cp",
            "/src/a.txt",
            "/dest",
            "--name",
            "a2.txt",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["items"][0]["ids"], json!([201]));
}
