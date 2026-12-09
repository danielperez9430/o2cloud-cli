//! `labels` changes against a mock O2 Cloud: what each one sends, and
//! what it refuses without asking O2 anything.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

/// Two people, a place and an album, as `label?action=get` lists them.
async fn labels(o2: &O2) {
    Mock::given(method("POST"))
        .and(path("/sapi/label"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"more": false, "labels": [
                {"labelid": 1, "name": null, "origin": "face", "items": [10, 11], "coverid": 10,
                 "cover": {"id": 10, "boundary": {
                     "upperleft": {"x": 20.0, "y": 10.0}, "lowerright": {"x": 30.0, "y": 25.0}}}},
                {"labelid": 2, "name": null, "origin": "face", "items": [12],
                 "cover": {"id": 99, "boundary": {
                     "upperleft": {"x": 1.0, "y": 1.0}, "lowerright": {"x": 2.0, "y": 2.0}}}},
                {"labelid": 3, "name": "Vigo", "origin": "geolocalized", "items": [10]},
                {"labelid": 4, "name": "Verano", "origin": "omh", "items": [11]}
            ]}
        })))
        .mount(&o2.server)
        .await;
}

/// Answer `action` with `data`.
async fn answer(o2: &O2, action: &'static str, data: Value) {
    Mock::given(method("POST"))
        .and(path("/sapi/label"))
        .and(query_param("action", action))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": data })))
        .mount(&o2.server)
        .await;
}

/// The bodies of the `action` requests sent.
async fn sent(o2: &O2, action: &str) -> Vec<Value> {
    o2.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == "/sapi/label"
                && r.url
                    .query_pairs()
                    .any(|(k, v)| k == "action" && v == action)
        })
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

#[tokio::test]
async fn people_come_with_their_face() {
    let o2 = O2::start().await;
    labels(&o2).await;
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"media": [
                {"id": "10", "name": "a.jpg", "mediatype": "picture", "thumbnails": [
                    {"w": 320, "h": 240, "url": "/t/10/s"},
                    {"w": 1440, "h": 1080, "url": "/t/10/l"}]},
                {"id": "12", "name": "b.jpg", "mediatype": "picture", "thumbnails": [
                    {"w": 320, "h": 240, "url": "/t/12/s"}]}
            ]}})),
        )
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["labels", "--kind", "people", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let person = |id: u64| {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["ids"][0] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        person(1)["face"],
        json!({"x": 0.2, "y": 0.1, "w": 0.1, "h": 0.15})
    );
    // The large picture, to cut the face out of.
    let preview = person(1)["preview"].as_str().unwrap().to_string();
    assert!(preview.ends_with("/t/10/l"), "{preview}");
    // Its face is in photo 99, not the one shown (12): no box.
    assert_eq!(person(2)["face"], Value::Null);
}

#[tokio::test]
async fn renames_a_person_and_an_album() {
    let o2 = O2::start().await;
    labels(&o2).await;
    answer(&o2, "save", json!({})).await;
    let out = o2
        .cmd()
        .args(["labels", "rename", "1", "  Ana  García ", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["command"], "labels rename");
    assert_eq!(json_out(&out)["summary"]["renamed"], 1);
    // An album says it is one; a name goes back to none with null.
    let out = o2
        .cmd()
        .args(["labels", "rename", "Verano", "Invierno"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let out = o2
        .cmd()
        .args(["labels", "rename", "1", ""])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        sent(&o2, "save").await,
        [
            json!({"data": {"labelid": 1, "name": "Ana García"}}),
            json!({"data": {"labelid": 4, "name": "Invierno", "origin": "omh"}}),
            json!({"data": {"labelid": 1, "name": null}}),
        ]
    );
    // Only a person can be left without a name.
    let out = o2
        .cmd()
        .args(["labels", "rename", "Verano", " "])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(sent(&o2, "save").await.len(), 3);
}

#[tokio::test]
async fn merges_people_only() {
    let o2 = O2::start().await;
    labels(&o2).await;
    answer(&o2, "merge", json!({})).await;
    let out = o2
        .cmd()
        .args(["labels", "merge", "2", "--into", "1", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["summary"]["merged"], json!([2]));
    assert_eq!(
        sent(&o2, "merge").await,
        [json!({"data": {"labelids": [2, 1], "to": 1}})]
    );
    // A place isn't a person: refused before asking O2.
    let out = o2
        .cmd()
        .args(["labels", "merge", "Vigo", "--into", "1"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("not a person"), "{}", stderr(&out));
    assert_eq!(sent(&o2, "merge").await.len(), 1);
}

#[tokio::test]
async fn takes_out_puts_back_and_picks_the_cover() {
    let o2 = O2::start().await;
    labels(&o2).await;
    for action in ["remove-item", "add-item", "set-cover"] {
        answer(&o2, action, json!({})).await;
    }
    for args in [
        &["labels", "remove", "1", "11"][..],
        &["labels", "add", "1", "12", "10", "12"],
        &["labels", "cover", "1", "11"],
    ] {
        let out = o2.cmd().args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    }
    assert_eq!(
        sent(&o2, "remove-item").await,
        [json!({"data": {"items": [11], "labelid": 1}})]
    );
    // Only what isn't in it yet, once.
    assert_eq!(
        sent(&o2, "add-item").await,
        [json!({"data": {"items": [12], "labelid": 1}})]
    );
    assert_eq!(
        sent(&o2, "set-cover").await,
        [json!({"data": {"labelid": 1, "coverid": 11}})]
    );
    // A file that isn't in the label: not found, nothing sent.
    let out = o2
        .cmd()
        .args(["labels", "remove", "1", "99"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    let out = o2
        .cmd()
        .args(["labels", "cover", "1", "99"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert_eq!(sent(&o2, "remove-item").await.len(), 1);
    assert_eq!(sent(&o2, "set-cover").await.len(), 1);
}

#[tokio::test]
async fn says_what_o2_refused() {
    let o2 = O2::start().await;
    labels(&o2).await;
    Mock::given(method("POST"))
        .and(path("/sapi/label"))
        .and(query_param("action", "save"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": {"code": "LAB-1004", "message": "Missing mandatory parameter name"}
        })))
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["labels", "rename", "1", "Ana", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let all = stderr(&out) + &String::from_utf8_lossy(&out.stdout);
    assert!(all.contains("LAB-1004"), "{all}");
}

#[tokio::test]
async fn labels_stop_when_the_server_always_says_more() {
    // A server that always says there is more: the run stops, with an
    // error, rather than asking forever.
    let o2 = O2::start().await;
    Mock::given(method("POST"))
        .and(path("/sapi/label"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"more": true, "labels": [
                {"labelid": 1, "name": "Vigo", "origin": "geolocalized", "items": [10]}
            ]}
        })))
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["labels", "--json"])
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .unwrap();
    assert!(!out.status.success());
    let all = stderr(&out) + &String::from_utf8_lossy(&out.stdout);
    assert!(all.contains("still more after 50 pages"), "{all}");
    let asked = o2.server.received_requests().await.unwrap().len();
    assert!(asked <= 60, "{asked}");
}
