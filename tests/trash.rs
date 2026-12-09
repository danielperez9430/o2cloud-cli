//! `trash empty` against a mock O2 Cloud: what it does when the empty
//! request fails, and what O2 leaves behind.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

fn files(n: u64) -> Vec<Value> {
    (1..=n)
        .map(|i| json!({"type": "media", "mediatype": "file", "name": format!("o2t-{i}.txt"), "id": 100 + i, "date": 1, "size": 3}))
        .collect()
}

/// The trash lists `first` once, then `then` every time after.
async fn trash(o2: &O2, first: Vec<Value>, then: Vec<Value>) {
    Mock::given(method("POST"))
        .and(path("/sapi/media/trash"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"entries": first}})))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/trash"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"entries": then}})))
        .with_priority(2)
        .mount(&o2.server)
        .await;
    fallbacks(o2).await;
}

/// Anything else (storage, in-use checks, deletions): fine, empty.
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

async fn listings(o2: &O2) -> usize {
    o2.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == "/sapi/media/trash"
                && r.url
                    .query_pairs()
                    .any(|(k, v)| k == "action" && v == "get")
        })
        .count()
}

#[tokio::test]
async fn an_empty_that_failed_but_emptied_it_is_done() {
    // The request answered 502 (a gateway that gave up), but the trash is
    // empty after it: done, not an error.
    let o2 = O2::start().await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/trash"))
        .and(query_param("action", "empty"))
        .respond_with(ResponseTemplate::new(502).set_body_string("Bad Gateway"))
        .with_priority(1)
        .mount(&o2.server)
        .await;
    trash(&o2, files(2), Vec::new()).await;
    let out = o2
        .cmd()
        .args(["trash", "empty", "-y", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["summary"]["failed"], 0, "{v}");
}

#[tokio::test]
async fn an_empty_that_failed_and_cant_be_checked_is_its_error() {
    let o2 = O2::start().await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/trash"))
        .and(query_param("action", "empty"))
        .respond_with(ResponseTemplate::new(502).set_body_string("Bad Gateway"))
        .with_priority(1)
        .mount(&o2.server)
        .await;
    // Listed before; then the listing fails too.
    Mock::given(method("POST"))
        .and(path("/sapi/media/trash"))
        .and(query_param("action", "get"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"entries": files(2)}})),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/trash"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(2)
        .mount(&o2.server)
        .await;
    fallbacks(&o2).await;
    let out = o2
        .cmd()
        .args(["trash", "empty", "-y", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["error"]["code"], "server_error");
}

#[tokio::test]
async fn what_the_empty_left_is_listed_once_not_once_a_chunk() {
    // The empty left 250 files: they go 100 at a time, without listing
    // the whole trash again before each 100.
    let o2 = O2::start().await;
    trash(&o2, files(250), files(250)).await;
    let _ = o2
        .cmd()
        .args(["trash", "empty", "-y", "--json"])
        .output()
        .unwrap();
    let n = listings(&o2).await;
    // Before, after the empty, in the purge, and at the end.
    assert!(n <= 4, "{n} listings");
    // And they were sent: 3 deletions of up to 100.
    let deletions = o2
        .server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path() == "/sapi/media"
                && r.url
                    .query_pairs()
                    .any(|(k, v)| k == "action" && v == "delete")
        })
        .count();
    assert_eq!(deletions, 3);
}
