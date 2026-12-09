//! Movistar Cloud (`--service movistar`) against a mock server: the same
//! API as O2 Cloud's, sent as its own website sends it, and a session that
//! never goes to the other service.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const ROOT: u64 = 1;

/// A run's arguments, environment variable and config.toml.
type Run<'a> = (&'a [&'a str], Option<(&'a str, &'a str)>, Option<&'a str>);
const MOVISTAR: &str = "https://micloud.movistar.es";

/// A web session of `service` (none: one from before 2.3, O2 Cloud's).
fn session(service: Option<&str>) -> Value {
    let mut s = json!({
        "validationkey": KEY,
        "jsessionid": "test-jsessionid",
        "platform": "web",
        "msisdn": "600000000",
        "device_id": "test-device",
        "logged_in_at": 1_700_000_000u64,
    });
    if let Some(service) = service {
        s["service"] = json!(service);
    }
    s
}

async fn account(o2: &O2) {
    o2.folders(&[(ROOT, "/", 0), (2, "Fotos", ROOT)]).await;
    o2.media(json!([])).await;
    o2.changes().await;
}

/// The `Origin` and `referer` of every request the server got.
async fn sent_from(o2: &O2) -> Vec<(String, String)> {
    o2.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            let h = |name: &str| {
                r.headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string()
            };
            (h("origin"), h("referer"))
        })
        .collect()
}

#[tokio::test]
async fn logs_in_to_movistar_cloud_and_remembers_it() {
    let o2 = O2::start_with(None).await;
    Mock::given(method("GET"))
        .and(path("/sapi/profile/role"))
        .and(query_param("validationkey", "pasted-key"))
        .and(header("origin", MOVISTAR))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args([
            "--service",
            "movistar",
            "login",
            "--jsessionid",
            "pasted-jsessionid",
            "--validationkey",
            "pasted-key",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(o2.saved_session().unwrap()["service"], "movistar");
}

#[tokio::test]
async fn a_movistar_session_talks_to_movistar_cloud() {
    let o2 = O2::start_with(Some(session(Some("movistar")))).await;
    account(&o2).await;
    // No --service: the session's.
    let out = o2.cmd().args(["ls", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let sent = sent_from(&o2).await;
    assert!(!sent.is_empty());
    for (origin, referer) in &sent {
        assert_eq!(origin, MOVISTAR);
        // Not every call says where it comes from; those that do, its site.
        assert!(
            referer.is_empty() || referer.starts_with(MOVISTAR),
            "{referer}"
        );
    }
    // Its cache apart from O2 Cloud's.
    let cache = o2.dir.path().join("cache/o2cli");
    assert!(cache.join("movistar/media-cache.json").exists());
    assert!(!cache.join("media-cache.json").exists());
}

#[tokio::test]
async fn an_o2_session_still_talks_to_o2_cloud() {
    // Sessions from before 2.3 say no service: O2 Cloud's.
    let o2 = O2::start_with(Some(session(None))).await;
    account(&o2).await;
    let out = o2.cmd().args(["ls", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    for (origin, _) in sent_from(&o2).await {
        assert_eq!(origin, "https://cloud.o2online.es");
    }
    assert!(o2.dir.path().join("cache/o2cli/media-cache.json").exists());
}

#[tokio::test]
async fn a_session_is_never_sent_to_the_other_service() {
    let o2 = O2::start_with(Some(session(None))).await;
    account(&o2).await;
    let config = o2.dir.path().join("config/o2cli/config.toml");
    // `--service`, `O2CLOUD_SERVICE` and config.toml: each chooses.
    let runs: [Run; 3] = [
        (&["--service", "movistar", "ls"], None, None),
        (&["ls"], Some(("O2CLOUD_SERVICE", "movistar")), None),
        (&["ls"], None, Some("service = \"movistar\"\n")),
    ];
    for (args, env, toml) in runs {
        match toml {
            Some(t) => std::fs::write(&config, t).unwrap(),
            None => {
                let _ = std::fs::remove_file(&config);
            }
        }
        let mut cmd = o2.cmd();
        if let Some((k, v)) = env {
            cmd.env(k, v);
        }
        let out = cmd.args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(4), "{args:?} {}", stderr(&out));
        let err = stderr(&out);
        assert!(err.contains("the session is for O2 Cloud"), "{err}");
        assert!(err.contains("o2cloud --service movistar login"), "{err}");
    }
    // Nothing reached the server, under either name.
    assert!(o2.server.received_requests().await.unwrap().is_empty());
    // The session is still there, for O2 Cloud.
    assert_eq!(o2.saved_session().unwrap()["validationkey"], KEY);
}

#[tokio::test]
async fn the_app_login_works_for_movistar_too() {
    // Movistar Cloud has its own mobile-app OAuth login, so `--service
    // movistar login --oauth-client-id …` is no longer refused: it opens
    // the login window (which a test run has none of, so it stops there),
    // rather than failing with "only for O2 Cloud".
    let o2 = O2::start_with(None).await;
    let out = o2
        .cmd()
        .env("O2CLOUD_LOGIN_WINDOW", "1")
        .args([
            "--service",
            "movistar",
            "login",
            "--oauth-client-id",
            "test-id",
            "--oauth-client-secret",
            "test-secret",
        ])
        .output()
        .unwrap();
    assert!(
        !stderr(&out).contains("only for O2 Cloud"),
        "{}",
        stderr(&out)
    );
    // Got as far as the login window, and no token exchange was attempted:
    // a build with one stops at it (a test run never opens one, exit 4); a
    // build without one says so instead.
    if cfg!(feature = "login-window") {
        assert!(
            stderr(&out).contains("no login window in a test run"),
            "{}",
            stderr(&out)
        );
        assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    } else {
        assert!(
            stderr(&out).contains("this build of o2cloud has no login window"),
            "{}",
            stderr(&out)
        );
        assert!(!out.status.success(), "{}", stderr(&out));
    }
    assert!(o2.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn logout_forgets_both_caches() {
    let o2 = O2::start_with(Some(session(Some("movistar")))).await;
    let cache = o2.dir.path().join("cache/o2cli");
    std::fs::create_dir_all(cache.join("movistar")).unwrap();
    for f in [
        cache.join("media-cache.json"),
        cache.join("movistar/media-cache.json"),
    ] {
        std::fs::write(&f, "{}").unwrap();
    }
    let out = o2.cmd().args(["logout"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!cache.join("media-cache.json").exists());
    assert!(!cache.join("movistar/media-cache.json").exists());
}

#[tokio::test]
async fn status_and_capabilities_say_the_service() {
    let o2 = O2::start_with(Some(session(Some("movistar")))).await;
    Mock::given(method("GET"))
        .and(path("/sapi/profile/role"))
        .and(header("origin", MOVISTAR))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .mount(&o2.server)
        .await;
    let out = o2.cmd().args(["status", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let item = &json_out(&out)["items"][0];
    assert_eq!(item["service"], "movistar");
    assert_eq!(item["session"], "active");
    let out = o2.cmd().args(["capabilities", "--json"]).output().unwrap();
    let v = json_out(&out);
    let features = v["summary"]["features"]
        .as_array()
        .or(v["items"][0]["features"].as_array())
        .cloned()
        .unwrap_or_default();
    assert!(features.contains(&json!("services")), "{v}");
}

#[tokio::test]
async fn its_warnings_name_movistar_cloud() {
    let o2 = O2::start_with(Some(session(Some("movistar")))).await;
    account(&o2).await;
    // A folder name of nothing but emoji: refused before anything is sent,
    // and the message says which service drops them.
    let out = o2.cmd().args(["mkdir", "/😀😀"]).output().unwrap();
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("Movistar Cloud drops emoji"), "{err}");
    assert!(!err.contains("O2 Cloud"), "{err}");
}

#[tokio::test]
async fn status_says_why_rather_than_logged_out() {
    // Another service's session: an error, not "logged out" (logging in to
    // O2 Cloud again wouldn't help).
    let o2 = O2::start_with(Some(session(None))).await;
    let out = o2
        .cmd()
        .args(["--service", "movistar", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert_eq!(json_out(&out)["error"]["code"], "auth_failed");
    // No session at all: logged out, and the login to suggest is to the
    // service chosen.
    let o2 = O2::start_with(None).await;
    let out = o2
        .cmd()
        .args(["--service", "movistar", "status"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("o2cloud --service movistar login"), "{text}");
    let out = o2.cmd().args(["status", "--json"]).output().unwrap();
    assert!(out.status.success());
    assert_eq!(json_out(&out)["items"][0]["logged_in"], false);
}

#[tokio::test]
async fn a_cookie_login_goes_to_the_stored_sessions_service() {
    // A Movistar session, and new cookies with no --service: they are
    // Movistar's, checked there and stored as such.
    let o2 = O2::start_with(Some(session(Some("movistar")))).await;
    Mock::given(method("GET"))
        .and(path("/sapi/profile/role"))
        .and(header("origin", MOVISTAR))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args([
            "login",
            "--jsessionid",
            "new-js",
            "--validationkey",
            "new-key",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let saved = o2.saved_session().unwrap();
    assert_eq!(saved["service"], "movistar");
    assert_eq!(saved["validationkey"], "new-key");
}

#[tokio::test]
async fn logout_of_another_service_leaves_the_session() {
    let o2 = O2::start_with(Some(session(None))).await;
    let out = o2
        .cmd()
        .args(["--service", "movistar", "logout"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert_eq!(o2.saved_session().unwrap()["validationkey"], KEY);
    // Its own service, or none given: logged out.
    let out = o2
        .cmd()
        .args(["--service", "o2", "logout"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(o2.saved_session().is_none());
}
