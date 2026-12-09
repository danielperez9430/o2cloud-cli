//! `shares` and `unshare` against a mock O2 Cloud: links to folders and
//! to files, as O2's website lists them.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

/// A link to /Fotos (folder 5) with ID `folder_link`, and two to files:
/// one to a.jpg and another (`file_link`) to three files.
async fn links(o2: &O2, folder_link: u64, file_link: u64) {
    o2.folders(&[(1, "/", 0), (5, "Fotos", 1)]).await;
    Mock::given(method("POST"))
        .and(path("/sapi/link"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"links": [{"id": folder_link, "folderid": 5, "foldername": "Fotos",
                                "url": "https://o2.test/share/f/a", "usages": 3}]}
        })))
        .mount(&o2.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sapi/media/set"))
        .and(query_param("action", "list-media-sets"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"links": [
                {"id": 70, "url": "https://o2.test/share/x", "creationdate": 1_700_000_000_000u64,
                 "numberofmedia": 1, "cover": {"id": "10", "type": "picture", "name": "a.jpg"}},
                {"id": file_link, "url": "https://o2.test/share/y", "creationdate": 1_700_000_000_000u64,
                 "numberofmedia": 3, "cover": {"id": "11", "type": "picture", "name": "b.jpg"}}
            ]}
        })))
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"media": [
                {"id": "10", "name": "a.jpg", "mediatype": "picture", "thumbnails": [
                    {"w": 320, "h": 240, "url": "/t/10/s"}]}
            ]}})),
        )
        .mount(&o2.server)
        .await;
}

/// Answer the deletion of links: to folders and to files.
async fn deletions(o2: &O2) {
    for p in ["/sapi/link", "/sapi/media/set"] {
        Mock::given(method("POST"))
            .and(path(p))
            .and(query_param("action", "delete"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
            .mount(&o2.server)
            .await;
    }
}

/// The bodies of the deletions sent to `p`.
async fn deleted(o2: &O2, p: &str) -> Vec<Value> {
    o2.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == p
                && r.url
                    .query_pairs()
                    .any(|(k, v)| k == "action" && v == "delete")
        })
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

#[tokio::test]
async fn lists_links_to_folders_and_to_files() {
    let o2 = O2::start().await;
    links(&o2, 60, 71).await;
    let out = o2.cmd().args(["shares", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["target_kind"], "folder");
    assert_eq!(items[0]["path"], "/Fotos");
    assert_eq!(items[1]["target_kind"], "file");
    assert_eq!(items[1]["ids"], json!([70]));
    assert_eq!(items[1]["count"], 1);
    assert_eq!(items[1]["name"], "a.jpg");
    assert_eq!(items[1]["cover"], 10);
    assert_eq!(items[1]["created"], "2023-11-14T22:13:20Z");
    let thumbnail = items[1]["thumbnail"].as_str().unwrap();
    assert!(thumbnail.ends_with("/t/10/s"), "{thumbnail}");
    // Its first file isn't in the account's any more: no picture.
    assert_eq!(items[2]["thumbnail"], Value::Null);
    assert_eq!(v["summary"], json!({"links": 3, "folders": 1, "files": 2}));

    // As text, too: the files a link has.
    let out = o2.cmd().args(["shares"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Fotos/"), "{text}");
    assert!(text.contains("b.jpg (+2 more)"), "{text}");
}

#[tokio::test]
async fn removes_a_link_to_files_by_its_id() {
    let o2 = O2::start().await;
    links(&o2, 60, 71).await;
    deletions(&o2).await;
    let out = o2.cmd().args(["unshare", "71", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["items"][0]["target_kind"], "file");
    assert_eq!(
        deleted(&o2, "/sapi/media/set").await,
        [json!({"data": {"ids": [71]}})]
    );
    // A folder's still goes where it went.
    let out = o2.cmd().args(["unshare", "60"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        deleted(&o2, "/sapi/link").await,
        [json!({"data": {"ids": [60]}})]
    );
    assert_eq!(deleted(&o2, "/sapi/media/set").await.len(), 1);
}

#[tokio::test]
async fn an_id_of_both_kinds_removes_nothing() {
    let o2 = O2::start().await;
    links(&o2, 71, 71).await;
    deletions(&o2).await;
    let out = o2.cmd().args(["unshare", "71"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(deleted(&o2, "/sapi/link").await.is_empty());
    assert!(deleted(&o2, "/sapi/media/set").await.is_empty());
}

/// The paths asked for, as `METHOD /path`.
async fn asked(o2: &O2) -> Vec<String> {
    o2.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect()
}

/// Links to files only, `list` as O2 answers it.
async fn file_links_only(o2: &O2, list: Value) {
    Mock::given(method("POST"))
        .and(path("/sapi/link"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"links": []}})))
        .mount(&o2.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sapi/media/set"))
        .and(query_param("action", "list-media-sets"))
        .respond_with(ResponseTemplate::new(200).set_body_json(list))
        .mount(&o2.server)
        .await;
}

#[tokio::test]
async fn nothing_shared() {
    let o2 = O2::start().await;
    // O2 may leave `data` out when there are none.
    file_links_only(&o2, json!({"responsetime": 1})).await;
    let out = o2.cmd().args(["shares", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        json_out(&out)["summary"],
        json!({"links": 0, "folders": 0, "files": 0})
    );
    let out = o2.cmd().args(["shares"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Nothing shared."));
}

#[tokio::test]
async fn odd_links_to_files_still_list() {
    let o2 = O2::start().await;
    // Its first file gone, a date as text, no count: listed all the same;
    // and no folders' paths looked up, with no links to folders.
    file_links_only(
        &o2,
        json!({"data": {"links": [
            {"id": "80", "url": "https://o2.test/share/z", "creationdate": "1700000000000", "cover": {}}
        ]}}),
    )
    .await;
    let out = o2.cmd().args(["shares", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let link = &v["items"][0];
    assert_eq!(link["ids"], json!([80]));
    assert_eq!(link["cover"], Value::Null);
    assert_eq!(link["count"], Value::Null);
    assert_eq!(link["created"], "2023-11-14T22:13:20Z");
    // Only the session's check asks for the folders.
    let requests = asked(&o2).await;
    let folders = requests
        .iter()
        .filter(|r| r.ends_with("/sapi/media/folder"))
        .count();
    assert_eq!(folders, 1, "{requests:?}");
    let out = o2.cmd().args(["shares"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 file"));
}

#[tokio::test]
async fn links_list_without_their_pictures_if_o2_cant_say() {
    let o2 = O2::start().await;
    file_links_only(
        &o2,
        json!({"data": {"links": [
            {"id": 70, "url": "https://o2.test/share/x", "numberofmedia": 1,
             "cover": {"id": 10, "name": "a.jpg"}}
        ]}}),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": {"code": "MED-1017", "message": "Media is being validated"}
        })))
        .mount(&o2.server)
        .await;
    let out = o2.cmd().args(["shares", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["items"][0]["name"], "a.jpg");
    assert_eq!(v["items"][0]["thumbnail"], Value::Null);
}

#[tokio::test]
async fn a_server_error_listing_links_to_files_is_asked_again() {
    let o2 = O2::start().await;
    links(&o2, 60, 71).await;
    Mock::given(method("GET"))
        .and(path("/sapi/media/set"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&o2.server)
        .await;
    let out = o2.cmd().args(["shares", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["summary"]["files"], 2);
}

#[tokio::test]
async fn a_folder_unshares_without_the_list_of_links_to_files() {
    let o2 = O2::start().await;
    links(&o2, 60, 71).await;
    deletions(&o2).await;
    // That list refused: a folder's link goes all the same, by its path,
    // its ID or the folder's ID.
    Mock::given(method("GET"))
        .and(path("/sapi/media/set"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": {"code": "COM-1000", "message": "Refused"}
        })))
        .with_priority(1)
        .mount(&o2.server)
        .await;
    for target in ["/Fotos", "60", "5"] {
        let out = o2.cmd().args(["unshare", target]).output().unwrap();
        assert!(out.status.success(), "{target}: {}", stderr(&out));
    }
    assert_eq!(deleted(&o2, "/sapi/link").await.len(), 3);
    // An ID that is nothing else: the error, not a guess.
    let out = o2.cmd().args(["unshare", "71"]).output().unwrap();
    assert!(!out.status.success());
    assert!(deleted(&o2, "/sapi/media/set").await.is_empty());
}

#[tokio::test]
async fn a_shared_folders_id_that_is_also_a_link_to_files_removes_nothing() {
    let o2 = O2::start().await;
    // Folder 5 is shared, and a link to files has ID 5.
    links(&o2, 60, 5).await;
    deletions(&o2).await;
    let out = o2.cmd().args(["unshare", "5"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("shared folder"), "{}", stderr(&out));
    assert!(deleted(&o2, "/sapi/link").await.is_empty());
    assert!(deleted(&o2, "/sapi/media/set").await.is_empty());
}

#[tokio::test]
async fn a_folder_by_its_path_never_asks_for_links_to_files() {
    let o2 = O2::start().await;
    links(&o2, 60, 71).await;
    deletions(&o2).await;
    let out = o2
        .cmd()
        .args(["unshare", "/Fotos", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["items"][0]["target_kind"], "folder");
    assert!(!asked(&o2)
        .await
        .iter()
        .any(|r| r.contains("/sapi/media/set")));
}

#[tokio::test]
async fn a_link_id_is_only_a_link() {
    let o2 = O2::start().await;
    // Folder 5 is shared (link 60), and a link to files has ID 71.
    links(&o2, 60, 71).await;
    deletions(&o2).await;
    // No link 5: not the shared folder with that ID, and nothing removed
    // (a plain `5` would unshare the folder, as before).
    let out = o2.cmd().args(["unshare", "link:5"]).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(stderr(&out).contains("no public link"), "{}", stderr(&out));
    // A link gone since `shares` listed it: the same.
    let out = o2.cmd().args(["unshare", "link:99"]).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(deleted(&o2, "/sapi/link").await.is_empty());
    assert!(deleted(&o2, "/sapi/media/set").await.is_empty());

    // Links that are there: each where it goes.
    let out = o2
        .cmd()
        .args(["unshare", "link:71", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let item = &json_out(&out)["items"][0];
    assert_eq!(item["ids"], json!([71]));
    assert_eq!(item["target_kind"], "file");
    let out = o2.cmd().args(["unshare", "link:60"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        deleted(&o2, "/sapi/media/set").await,
        [json!({"data": {"ids": [71]}})]
    );
    assert_eq!(
        deleted(&o2, "/sapi/link").await,
        [json!({"data": {"ids": [60]}})]
    );
}

#[tokio::test]
async fn a_link_id_that_is_also_a_shared_folders_is_the_link() {
    let o2 = O2::start().await;
    // Folder 5 is shared, and a link to files has ID 5: `5` is refused,
    // `link:5` is the link and `folder:5` the folder.
    links(&o2, 60, 5).await;
    deletions(&o2).await;
    let out = o2.cmd().args(["unshare", "link:5"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        deleted(&o2, "/sapi/media/set").await,
        [json!({"data": {"ids": [5]}})]
    );
    assert!(deleted(&o2, "/sapi/link").await.is_empty());
    let out = o2
        .cmd()
        .args(["unshare", "folder:5", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["items"][0]["target_kind"], "folder");
    assert_eq!(
        deleted(&o2, "/sapi/link").await,
        [json!({"data": {"ids": [60]}})]
    );
}

#[tokio::test]
async fn a_file_id_is_no_link() {
    let o2 = O2::start().await;
    links(&o2, 60, 71).await;
    deletions(&o2).await;
    // A file's link goes by the link's ID; no folder 71.
    let out = o2.cmd().args(["unshare", "file:71"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let out = o2.cmd().args(["unshare", "folder:71"]).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(stderr(&out).contains("no folder"), "{}", stderr(&out));
    // Folder 1 (the root) is there, but not shared.
    let out = o2.cmd().args(["unshare", "folder:1"]).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(stderr(&out).contains("not shared"), "{}", stderr(&out));
    assert!(deleted(&o2, "/sapi/link").await.is_empty());
    assert!(deleted(&o2, "/sapi/media/set").await.is_empty());
}
