// Without the window, only its error is used here; the rest is tested.
#![cfg_attr(not(feature = "login-window"), allow(dead_code))]

use std::str::FromStr;

use url::Url;

use crate::error::O2Error;

/// Redirect target of the mobile-app OAuth flow (app token login):
/// `clientoauth.html?code=...&state=...` on the service's own cloud host
/// (`service::oidc_redirect_uri`). Where the web login comes back, and
/// where it fails, are also the service's (`crate::service`).
#[cfg(feature = "login-window")]
mod window;

/// What to do where the login window can't open.
const NO_WINDOW_HINT: &str = "Log in from the terminal instead, with a browser's \
     cookies: `o2cloud login --jsessionid ... --validationkey ...` (see \"Logging in \
     without a login window\" in the README)";

/// Open the login window at `auth_url` and wait for the redirect that
/// ends the login: `(code, state)`. Blocks until the user completes or
/// cancels it; must run on the main thread.
///
/// If the window can't open on this system (no graphical session, a
/// missing or broken WebView, or the window library failing, even by
/// panicking), the error says so and how to log in from the terminal,
/// rather than the CLI crashing.
pub fn intercept_oauth_code_sync(auth_url: &str, title: &str) -> Result<(String, String), O2Error> {
    #[cfg(not(feature = "login-window"))]
    {
        let _ = (auth_url, title);
        return Err(no_window_in_this_build());
    }
    // A test run never opens a login window (see `crate::testing`).
    #[allow(unreachable_code)]
    if crate::testing::active() {
        return Err(O2Error::Auth("no login window in a test run".into()));
    }
    #[cfg(feature = "login-window")]
    return guarded(|| window::open_login_window(auth_url, title));
    #[cfg(not(feature = "login-window"))]
    unreachable!()
}

/// The error of a build without the login window (`--no-default-features`,
/// as for a NAS): how to log in without it.
#[cfg_attr(feature = "login-window", allow(dead_code))]
fn no_window_in_this_build() -> O2Error {
    O2Error::WebView(format!(
        "this build of o2cloud has no login window (it was built without the \
         `login-window` feature). {}, or log in on a computer with a login window, with \
         O2CLOUD_KEYCHAIN=0 so that the session is all in its `auth.json`, and copy that \
         file into {} here (an app login keeps renewing itself)",
        NO_WINDOW_HINT,
        crate::config::config_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|_| "o2cloud's settings folder".into())
    ))
}

/// `open` (opening the login window), with its failures, panics included,
/// turned into a `WebView` error that says what to do instead.
fn guarded<T>(open: impl FnOnce() -> Result<T, O2Error>) -> Result<T, O2Error> {
    // A panic is logged, not reported as a crash: it is handled here.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|info| {
        crate::log::error(
            "login",
            "the login window failed",
            serde_json::json!({ "panic": info.to_string() }),
        );
    }));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(open));
    std::panic::set_hook(previous);
    let cannot_open = |why: &str| {
        let extra = if cfg!(target_os = "linux") {
            " If the window opens but stays blank (NVIDIA), try \
             `WEBKIT_DISABLE_DMABUF_RENDERER=1 o2cloud login`."
        } else {
            ""
        };
        O2Error::WebView(format!(
            "the login window can't open on this system ({}). {}.{}",
            why.trim_end_matches('.'),
            NO_WINDOW_HINT,
            extra
        ))
    };
    match result {
        Ok(Err(O2Error::WebView(why))) => Err(cannot_open(&why)),
        Ok(other) => other,
        Err(panic) => {
            let why = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "it failed".into());
            Err(cannot_open(&why))
        }
    }
}

/// Decide what to do with a navigation: `None` lets it through; `Some`
/// means the login finished, successfully (`code`, `state`) or not.
pub(crate) fn classify_redirect(url: &str) -> Option<Result<(String, String), String>> {
    classify_redirect_for(crate::service::current(), url)
}

/// `classify_redirect` for `service`, whichever this run's is.
fn classify_redirect_for(
    service: crate::service::Service,
    url: &str,
) -> Option<Result<(String, String), String>> {
    if url.starts_with(service.login_error_url()) {
        return Some(Err(format!("Login was rejected by {}", service.name())));
    }
    if !url.starts_with(service.login_redirect_url())
        && !url.starts_with(service.oidc_redirect_uri())
    {
        return None;
    }
    if let Some((code, state)) = extract_oauth_params(url) {
        return Some(Ok((code, state)));
    }
    let parsed = Url::from_str(url).ok();
    let param = |name: &str| {
        parsed.as_ref().and_then(|u| {
            u.query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        })
    };
    Some(Err(match (param("error"), param("error_description")) {
        (Some(e), Some(d)) => format!("Login failed: {} ({})", d, e),
        (Some(e), None) => format!("Login failed: {}", e),
        _ => "Login redirect did not include an authorization code".into(),
    }))
}

/// Parse the `code` and `state` query parameters from a URL.
///
/// Expected URL shape:
/// `https://cloud.o2online.es/sapi/login/oauth?code=...&state=...`
fn extract_oauth_params(url_str: &str) -> Option<(String, String)> {
    let url = Url::from_str(url_str).ok()?;
    let code = url
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.to_string())?;
    let state = url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.to_string())?;
    Some((code, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_redirect_matches_each_services_clientoauth() {
        use crate::service::Service;
        // The app-login redirect is on the service's own cloud host; the
        // other service's must not be taken for it. Without changing this
        // run's service: other tests running meanwhile read it.
        for s in [Service::Movistar, Service::O2] {
            let ok = format!("{}?code=abc&state=xyz", s.oidc_redirect_uri());
            assert_eq!(
                classify_redirect_for(s, &ok),
                Some(Ok(("abc".into(), "xyz".into()))),
                "{}",
                s.name()
            );
            let other = if s == Service::O2 {
                Service::Movistar
            } else {
                Service::O2
            };
            let wrong = format!("{}?code=abc&state=xyz", other.oidc_redirect_uri());
            assert_eq!(classify_redirect_for(s, &wrong), None, "{}", s.name());
        }
    }

    #[test]
    fn test_guarded_login_window() {
        // The window library panicking (as GTK did, uninitialised): an
        // error saying to log in from the terminal, not a crash.
        let e = guarded::<()>(|| panic!("GDK has not been initialized")).unwrap_err();
        let msg = e.to_string();
        assert!(matches!(e, O2Error::WebView(_)));
        assert!(
            msg.contains("can't open on this system (GDK has not been initialized)"),
            "{msg}"
        );
        assert!(
            msg.contains("o2cloud login --jsessionid ... --validationkey ..."),
            "{msg}"
        );
        // Its own errors: the same advice.
        let e = guarded::<()>(|| {
            Err(O2Error::WebView(
                "no display; a graphical session is required".into(),
            ))
        })
        .unwrap_err();
        assert!(e
            .to_string()
            .contains("(no display; a graphical session is required)"));
        assert!(e.to_string().contains("--jsessionid"));
        // A cancelled or refused login isn't the window failing: as is.
        let e = guarded::<()>(|| Err(O2Error::Auth("Login cancelled by user".into()))).unwrap_err();
        assert_eq!(
            e.to_string(),
            "Authentication failed: Login cancelled by user"
        );
        assert_eq!(guarded(|| Ok(7)).unwrap(), 7);
        // The usual panic hook is back afterwards.
        assert!(std::panic::catch_unwind(|| panic!("after")).is_err());
    }

    #[test]
    fn test_extract_valid() {
        let (code, state) = extract_oauth_params(
            "https://cloud.o2online.es/sapi/login/oauth?code=abc123&state=xyz789",
        )
        .unwrap();
        assert_eq!(code, "abc123");
        assert_eq!(state, "xyz789");
    }

    #[test]
    fn test_extract_extra_params() {
        let (code, state) = extract_oauth_params(
            "https://cloud.o2online.es/sapi/login/oauth?code=abc&other=1&state=xyz&foo=bar",
        )
        .unwrap();
        assert_eq!(code, "abc");
        assert_eq!(state, "xyz");
    }

    #[test]
    fn test_extract_missing_code() {
        assert!(
            extract_oauth_params("https://cloud.o2online.es/sapi/login/oauth?state=xyz").is_none()
        );
    }

    #[test]
    fn test_classify_redirect() {
        assert_eq!(
            classify_redirect("https://t3.o2online.es/acceso/#/accessUserPassO2"),
            None
        );
        assert_eq!(
            classify_redirect("https://cloud.o2online.es/sapi/login/oauth?code=c&state=s"),
            Some(Ok(("c".into(), "s".into())))
        );
        assert_eq!(
            classify_redirect(
                "https://cloud.o2online.es/sapi/login/oauth?error=access_denied&error_description=User+cancelled&state=s"
            ),
            Some(Err("Login failed: User cancelled (access_denied)".into()))
        );
        assert!(matches!(
            classify_redirect("https://cloud.o2online.es/ui/html/oauth.html?x=1"),
            Some(Err(_))
        ));
    }

    #[test]
    fn test_extract_non_o2_url() {
        // extract_oauth_params doesn't filter by host — it just parses query params
        let result = extract_oauth_params("https://other.site.com/page?code=abc&state=xyz");
        assert!(result.is_some());
    }
}
