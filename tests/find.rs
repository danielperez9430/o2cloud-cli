//! `find` with filters, `du` and `completions`.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const DAY: u64 = 86_400_000;
/// 2024-01-01 UTC.
const Y2024: u64 = 1_704_067_200_000;

/// `/Fotos/2024`, `/Docs`; a photo in each Fotos folder, a PDF in Docs,
/// and a phone photo with no folder; one folder in the trash.
async fn an_account(o2: &O2) {
    o2.folders(&[(1, "/", 0), (2, "Fotos", 1), (3, "2024", 2), (4, "Docs", 1)])
        .await;
    o2.media(json!([
        {"id": "10", "name": "IMG_1.jpg", "folder": 3, "size": 3_000_000, "creationdate": Y2024 + 40 * DAY, "uploaded": Y2024 + 41 * DAY},
        {"id": "11", "name": "img_2.HEIC", "folder": 2, "size": 900, "creationdate": Y2024 - 10 * DAY, "uploaded": Y2024 + 2 * DAY},
        {"id": "12", "name": "factura 2024.pdf", "folder": 4, "size": 50_000, "creationdate": Y2024 + 5 * DAY},
        {"id": "13", "name": "phone.jpg", "size": 10, "creationdate": Y2024 + 400 * DAY}
    ]))
    .await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/trash"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"entries": [{"type": "folder", "name": "old", "id": 99, "date": 1}]}
        })))
        .mount(&o2.server)
        .await;
}

fn find(o2: &O2, args: &[&str]) -> Value {
    let out = o2
        .cmd()
        .arg("find")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    json_out(&out)
}

fn paths(v: &Value) -> Vec<String> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["path"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn find_filters() {
    let o2 = O2::start().await;
    an_account(&o2).await;
    // Text, as before: folders first, then files.
    assert_eq!(
        paths(&find(&o2, &["2024"])),
        ["/Fotos/2024", "/Docs/factura 2024.pdf"]
    );
    // A file type leaves folders out; photos go by extension.
    assert_eq!(
        paths(&find(&o2, &["--type", "photo", "-s", "size"])),
        ["/phone.jpg", "/Fotos/img_2.HEIC", "/Fotos/2024/IMG_1.jpg"]
    );
    assert_eq!(
        paths(&find(&o2, &["--type", "folder"])),
        ["/Docs", "/Fotos", "/Fotos/2024"]
    );
    assert_eq!(
        paths(&find(&o2, &["-n", "img_*", "--in", "/Fotos/2024"])),
        ["/Fotos/2024/IMG_1.jpg"]
    );
    // Sizes, dates taken and added.
    assert_eq!(
        paths(&find(&o2, &["--min-size", "1M"])),
        ["/Fotos/2024/IMG_1.jpg"]
    );
    assert_eq!(
        paths(&find(&o2, &["--after", "2024", "--before", "2024-02"])),
        ["/Docs/factura 2024.pdf", "/Fotos/2024/IMG_1.jpg"]
    );
    assert_eq!(
        paths(&find(&o2, &["--added-before", "2024-01-03"])),
        ["/Fotos/img_2.HEIC"]
    );
    // A limit keeps `total`.
    let v = find(
        &o2,
        &["--type", "photo", "-s", "date", "-r", "--limit", "1"],
    );
    assert_eq!(paths(&v), ["/phone.jpg"]);
    let s = &v["summary"];
    assert_eq!(
        (
            s["files"].as_u64(),
            s["total"].as_u64(),
            s["folders"].as_u64()
        ),
        (Some(1), Some(3), Some(0))
    );
    assert_eq!(s["bytes"], 3_000_910);
}

#[tokio::test]
async fn find_needs_something_to_look_for() {
    let o2 = O2::start().await;
    an_account(&o2).await;
    let out = o2.cmd().args(["find", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(json_out(&out)["error"]["code"], "invalid");
    for bad in [["--after", "2024-13"], ["--min-size", "big"]] {
        let out = o2.cmd().arg("find").args(bad).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{bad:?}");
    }
}

#[tokio::test]
async fn find_for_people() {
    let o2 = O2::start().await;
    an_account(&o2).await;
    let out = o2.cmd().args(["find", "img", "-l"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("/Fotos/2024/IMG_1.jpg") && text.contains("2024-02-10"),
        "{text}"
    );
    assert!(text.contains("0 folders and 2 files"), "{text}");
    let out = o2
        .cmd()
        .args(["find", "nothing-like-this"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("No results for 'nothing-like-this'"));
}

#[tokio::test]
async fn du_says_sizes_and_the_folder_limit() {
    let o2 = O2::start().await;
    an_account(&o2).await;
    let out = o2.cmd().args(["du", "-d", "2", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let rows: Vec<(String, u64, u64, u64, u64)> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["path"].as_str().unwrap().to_string(),
                i["size"].as_u64().unwrap(),
                i["files"].as_u64().unwrap(),
                i["folders"].as_u64().unwrap(),
                i["depth"].as_u64().unwrap(),
            )
        })
        .collect();
    // Biggest first, each folder's subfolders under it.
    assert_eq!(
        rows,
        [
            ("/Fotos".into(), 3_000_900, 2, 1, 1),
            ("/Fotos/2024".into(), 3_000_000, 1, 0, 2),
            ("/Docs".into(), 50_000, 1, 0, 1),
        ]
    );
    let s = &v["summary"];
    // The phone photo is in the root's total; `folders` are those under it.
    assert_eq!(
        (
            s["path"].as_str(),
            s["bytes"].as_u64(),
            s["files"].as_u64(),
            s["folders"].as_u64()
        ),
        (Some("/"), Some(3_050_910), Some(4), Some(3))
    );
    assert_eq!(s["folder_limit"]["at_least"], true);
    let limit = &s["folder_limit"];
    assert_eq!(
        (
            limit["account"].as_u64(),
            limit["trash"].as_u64(),
            limit["used"].as_u64(),
            limit["max"].as_u64()
        ),
        (Some(3), Some(1), Some(4), Some(10_000))
    );

    // A folder, and only its total.
    let out = o2
        .cmd()
        .args(["du", "/Fotos", "-d", "0", "--json"])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert!(v["items"].as_array().unwrap().is_empty());
    assert_eq!(v["summary"]["bytes"], 3_000_900);
    assert_eq!(v["summary"]["folders"], 1);

    let out = o2.cmd().args(["du"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("/Fotos/") && text.contains("(total)"),
        "{text}"
    );
    assert!(
        text.contains("Folders: at least 4 of the 10000") && text.contains("1 in the trash"),
        "{text}"
    );
}

#[test]
fn completions_for_each_shell() {
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let out = bare_cmd().args(["completions", shell]).output().unwrap();
        assert!(out.status.success(), "{shell}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("o2cloud") && text.contains("upload-dir"),
            "{shell}"
        );
    }
    let out = bare_cmd()
        .args(["completions", "zsh", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[tokio::test]
async fn find_in_a_folder_by_id_or_missing() {
    let o2 = O2::start().await;
    an_account(&o2).await;
    // By ID, as by path: what is under it, itself left out.
    assert_eq!(
        paths(&find(&o2, &["--in", "2"])),
        ["/Fotos/2024", "/Fotos/2024/IMG_1.jpg", "/Fotos/img_2.HEIC"]
    );
    // The root's own files, the phone's, are under `/`.
    assert!(
        paths(&find(&o2, &["--in", "/", "--type", "photo"])).contains(&"/phone.jpg".to_string())
    );
    let out = o2
        .cmd()
        .args(["find", "--in", "/Nope", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    // Only folders, with a size: nothing could match.
    let out = o2
        .cmd()
        .args(["find", "--type", "folder", "--min-size", "1", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    // A huge top size still takes everything; past the largest, refused.
    assert_eq!(
        find(&o2, &["--max-size", "16000000T"])["summary"]["total"],
        4
    );
    let out = o2
        .cmd()
        .args(["find", "--max-size", "16777216T"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[tokio::test]
async fn du_when_the_trash_cant_be_listed() {
    let o2 = O2::start().await;
    o2.folders(&[(1, "/", 0), (2, "Fotos", 1)]).await;
    o2.media(json!([])).await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/trash"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&o2.server)
        .await;
    let out = o2.cmd().args(["du", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let limit = &json_out(&out)["summary"]["folder_limit"];
    assert_eq!(
        (limit["account"].as_u64(), limit["used"].as_u64()),
        (Some(1), Some(1))
    );
    assert!(limit["trash"].is_null());
    assert_eq!(limit["at_least"], true);
    let out = o2.cmd().args(["du"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("at least 1 of") && text.contains("couldn't be listed"),
        "{text}"
    );
}

#[tokio::test]
async fn find_orders_folders_by_path_and_ignores_case() {
    let o2 = O2::start().await;
    o2.folders(&[
        (1, "/", 0),
        (2, "Fotos", 1),
        (3, "2024", 2),
        (4, "Fotos 2", 1),
    ])
    .await;
    o2.media(json!([
        {"id": "10", "name": "img_1.jpg", "folder": 3, "size": 5, "creationdate": Y2024},
        {"id": "11", "name": "IMG_2.jpg", "folder": 4, "size": 7, "creationdate": Y2024}
    ]))
    .await;
    o2.changes().await;
    // Each folder's subfolders right after it: `/Fotos 2` after `/Fotos/2024`.
    assert_eq!(
        paths(&find(&o2, &["--type", "folder"])),
        ["/Fotos", "/Fotos/2024", "/Fotos 2"]
    );
    // The text in any case.
    assert_eq!(paths(&find(&o2, &["IMG", "--type", "photo"])).len(), 2);
    // `ls -a --limit`: `bytes` and `total` of everything that matches.
    let out = o2
        .cmd()
        .args(["ls", "-a", "--limit", "1", "--json"])
        .output()
        .unwrap();
    let s = &json_out(&out)["summary"];
    assert_eq!(
        (
            s["files"].as_u64(),
            s["total"].as_u64(),
            s["bytes"].as_u64()
        ),
        (Some(1), Some(2), Some(12))
    );
}
