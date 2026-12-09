//! `faces` against a mock O2 Cloud: what it sends to turn face recognition
//! on or off, and what it refuses without sending anything.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

/// `GET /sapi/features` says face recognition is `status`, `times` times
/// (then the next mock mounted answers).
async fn features(o2: &O2, status: &str, times: Option<u64>) {
    let mock = Mock::given(method("GET"))
        .and(path("/sapi/features"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"features": [
                {"name": "tagging", "status": "active"},
                {"name": "facerecognition", "status": status, "deactivatablebyuser": false}
            ]}})),
        );
    match times {
        Some(n) => mock.up_to_n_times(n).mount(&o2.server).await,
        None => mock.mount(&o2.server).await,
    }
}

async fn switch(o2: &O2, action: &'static str) {
    Mock::given(method("POST"))
        .and(path("/sapi/features/facerecognition"))
        .and(query_param("action", action))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .mount(&o2.server)
        .await;
}

async fn properties(o2: &O2) {
    Mock::given(method("POST"))
        .and(path("/sapi/profile/properties"))
        .and(query_param("action", "set"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .mount(&o2.server)
        .await;
}

/// The requests that change something: `(method, path, action)`.
async fn changes(o2: &O2) -> Vec<(String, String, String)> {
    o2.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            r.url.path().starts_with("/sapi/features/")
                || r.url.path() == "/sapi/profile/properties"
        })
        .map(|r| {
            let action = r
                .url
                .query_pairs()
                .find(|(k, _)| k == "action")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            (r.method.to_string(), r.url.path().to_string(), action)
        })
        .collect()
}

fn summary(out: &std::process::Output) -> Value {
    json_out(out)["summary"].clone()
}

#[tokio::test]
async fn says_whether_it_is_on() {
    let o2 = O2::start().await;
    features(&o2, "active", None).await;
    let out = o2.cmd().args(["faces", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(summary(&out)["state"], "on");
    assert_eq!(summary(&out)["changed"], Value::Null);
    let out = o2.cmd().args(["faces"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Face recognition is on"));
    assert!(changes(&o2).await.is_empty());
}

#[tokio::test]
async fn turns_it_on_as_the_website_does() {
    let o2 = O2::start().await;
    features(&o2, "activatable", Some(1)).await;
    features(&o2, "activating", None).await;
    switch(&o2, "activate").await;
    properties(&o2).await;
    let out = o2.cmd().args(["faces", "on", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["command"], "faces on");
    assert_eq!(summary(&out)["changed"], true);
    assert_eq!(summary(&out)["state"], "turning_on");
    let sent = changes(&o2).await;
    assert_eq!(
        sent,
        [
            (
                "POST".into(),
                "/sapi/features/facerecognition".into(),
                "activate".into()
            ),
            (
                "POST".into(),
                "/sapi/profile/properties".into(),
                "set".into()
            ),
        ]
    );
    // The date it was turned on, as the website saves it.
    let reqs = o2.server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(
        &reqs
            .iter()
            .find(|r| r.url.path() == "/sapi/profile/properties")
            .unwrap()
            .body,
    )
    .unwrap();
    assert_eq!(
        body["data"]["properties"][0]["name"],
        "face-recognition.enable-date"
    );
    assert!(body["data"]["properties"][0]["value"].as_u64().unwrap() > 1_600_000_000_000);
}

#[tokio::test]
async fn on_when_it_is_on_or_not_offered_sends_nothing() {
    let o2 = O2::start().await;
    features(&o2, "active", None).await;
    let out = o2.cmd().args(["faces", "on", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(summary(&out)["changed"], false);

    let o2 = O2::start().await;
    features(&o2, "notactivatable", None).await;
    let out = o2.cmd().args(["faces", "on"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("not offered by O2 Cloud"),
        "{}",
        stderr(&out)
    );
    assert!(changes(&o2).await.is_empty());
}

#[tokio::test]
async fn off_asks_first() {
    let o2 = O2::start().await;
    features(&o2, "active", None).await;
    switch(&o2, "deactivate").await;
    // No terminal to ask at, no --yes: nothing is sent.
    let out = o2.cmd().args(["faces", "off"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("deletes the people it found"),
        "{}",
        stderr(&out)
    );
    assert!(changes(&o2).await.is_empty());
    // With --yes, off.
    let out = o2
        .cmd()
        .args(["faces", "off", "-y", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(summary(&out)["changed"], true);
    assert_eq!(
        changes(&o2).await,
        [(
            "POST".into(),
            "/sapi/features/facerecognition".into(),
            "deactivate".into()
        )]
    );
}

#[tokio::test]
async fn off_when_it_is_off_sends_nothing() {
    let o2 = O2::start().await;
    features(&o2, "activatable", None).await;
    let out = o2
        .cmd()
        .args(["faces", "off", "-y", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(summary(&out)["changed"], false);
    assert_eq!(summary(&out)["state"], "off");
    assert!(changes(&o2).await.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn off_answered_no_is_cancelled() {
    let o2 = O2::start().await;
    features(&o2, "active", None).await;
    switch(&o2, "deactivate").await;
    // At a terminal, answered no: cancelled (130), and nothing sent.
    assert_eq!(o2.at_terminal("faces off", "", "n\n"), Some(130));
    assert!(changes(&o2).await.is_empty());
}
