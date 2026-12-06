use std::str::FromStr;
use std::sync::mpsc;

use url::Url;
#[cfg(not(target_os = "linux"))]
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::Window,
};
use wry::WebViewBuilder;

use crate::error::O2Error;

/// Where Telefónica sends the browser back after login, with `code` and
/// `state` (or `error`) query parameters.
const LOGIN_REDIRECT_URL: &str = "https://cloud.o2online.es/sapi/login/oauth";
/// Redirect target of the mobile-app OAuth flow (manual token login):
/// `clientoauth.html?code=...&state=...`.
const NATIVE_REDIRECT_URL: &str = "https://cloud.o2online.es/ui/html/clientoauth.html";
/// Where O2 Cloud sends the browser when the OAuth flow fails.
const LOGIN_ERROR_URL: &str = "https://cloud.o2online.es/ui/html/oauth.html";

#[cfg(not(target_os = "linux"))]
/// Custom event sent from the navigation handler back to the event loop.
#[derive(Debug)]
enum AppEvent {
    /// The login redirect was reached: `(code, state)` or an error message.
    Redirect(Result<(String, String), String>),
}

#[cfg(not(target_os = "linux"))]
/// State for the temporary WebView window.
struct WebViewState {
    auth_url: String,
    title: String,
    tx: Option<mpsc::Sender<Result<(String, String), O2Error>>>,
    proxy: Option<winit::event_loop::EventLoopProxy<AppEvent>>,
    #[allow(dead_code)]
    window: Option<Window>,
    #[allow(dead_code)]
    webview: Option<wry::WebView>,
}

#[cfg(not(target_os = "linux"))]
impl WebViewState {
    /// Report a setup failure (e.g. no display available) to the caller
    /// and stop the event loop, instead of panicking.
    fn fail(&mut self, event_loop: &ActiveEventLoop, msg: String) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Err(O2Error::WebView(msg)));
        }
        event_loop.exit();
    }
}

#[cfg(not(target_os = "linux"))]
impl ApplicationHandler<AppEvent> for WebViewState {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let proxy = self
            .proxy
            .clone()
            .expect("proxy must be set before run_app");

        let mut attributes = Window::default_attributes();
        attributes.title = self.title.clone();
        attributes.inner_size = Some(winit::dpi::LogicalSize::new(480, 700).into());

        let window = match event_loop.create_window(attributes) {
            Ok(w) => w,
            Err(e) => return self.fail(event_loop, format!("failed to create window: {e}")),
        };

        let webview = WebViewBuilder::new()
            .with_url(&self.auth_url)
            .with_navigation_handler(move |url| match classify_redirect(&url) {
                Some(result) => {
                    let _ = proxy.send_event(AppEvent::Redirect(result));
                    // Block navigation: the CLI hands the code to O2 Cloud
                    // itself, in the session that started the login.
                    false
                }
                // allow all other navigations
                None => true,
            })
            .build(&window);
        let webview = match webview {
            Ok(w) => w,
            Err(e) => return self.fail(event_loop, format!("failed to build webview: {e}")),
        };

        self.window = Some(window);
        self.webview = Some(webview);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Redirect(result) => {
                if let Some(tx) = self.tx.take() {
                    let _ = tx.send(result.map_err(O2Error::Auth));
                }
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        if let WindowEvent::CloseRequested = event {
            // User closed the window before completing authentication
            if let Some(tx) = self.tx.take() {
                let _ = tx.send(Err(O2Error::Auth("Login cancelled by user".into())));
            }
            event_loop.exit();
        }
    }
}

/// Open a WebView window, navigate to the Telefónica authorization URL,
/// and wait for the OAuth2 redirect back to O2 Cloud that carries the
/// `code` and `state` parameters.
///
/// **macOS requirement**: this function MUST be called from the main
/// thread because `winit`'s `EventLoop` requires the Cocoa run loop to
/// live on the main thread.  It blocks until the user completes (or
/// cancels) authentication.
/// `title` is the window's title.
#[cfg(not(target_os = "linux"))]
fn open_login_window(auth_url: &str, title: &str) -> Result<(String, String), O2Error> {
    let (tx, rx) = mpsc::channel::<Result<(String, String), O2Error>>();
    let auth_url = auth_url.to_string();

    let event_loop = EventLoop::<AppEvent>::with_user_event()
        .build()
        .map_err(|e| O2Error::WebView(format!("{e}; a graphical session is required")))?;
    let proxy = event_loop.create_proxy();

    let mut state = WebViewState {
        auth_url,
        title: title.to_string(),
        tx: Some(tx),
        proxy: Some(proxy),
        window: None,
        webview: None,
    };

    // Blocks until event_loop.exit() is called.
    event_loop.run_app(&mut state).ok();

    rx.recv()
        .map_err(|_| O2Error::WebView("WebView closed unexpectedly".into()))?
}

/// Linux: the same window, made with GTK, which the WebView (WebKitGTK)
/// needs initialised and running, and which works on Wayland as well as
/// X11. (Through `winit`, GTK was never initialised and the login crashed
/// with "GDK has not been initialized", and only X11 could work.) Blocks
/// until the user completes or cancels the login, or closes the window.
#[cfg(target_os = "linux")]
fn open_login_window(auth_url: &str, title: &str) -> Result<(String, String), O2Error> {
    use gtk::prelude::*;
    use wry::WebViewBuilderExtUnix;

    gtk::init().map_err(|e| O2Error::WebView(format!("{e}; a graphical session is required")))?;
    let (tx, rx) = mpsc::channel::<Result<(String, String), O2Error>>();

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title(title);
    window.set_default_size(480, 700);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    window.add(&content);

    // Stops the login's main loop, once (a redirect and the window being
    // closed can both come).
    let quit = || {
        if gtk::main_level() > 0 {
            gtk::main_quit();
        }
    };
    let on_redirect = tx.clone();
    let webview = WebViewBuilder::new()
        .with_url(auth_url)
        .with_navigation_handler(move |url| match classify_redirect(&url) {
            Some(result) => {
                let _ = on_redirect.send(result.map_err(O2Error::Auth));
                quit();
                // Blocked: the CLI hands the code to O2 Cloud itself.
                false
            }
            None => true,
        })
        .build_gtk(&content);
    let webview = match webview {
        Ok(webview) => webview,
        Err(e) => {
            // SAFETY: the window is ours and not used after this.
            unsafe { window.destroy() };
            return Err(O2Error::WebView(format!("failed to build webview: {e}")));
        }
    };

    window.connect_delete_event(move |_, _| {
        let _ = tx.send(Err(O2Error::Auth("Login cancelled by user".into())));
        quit();
        gtk::glib::Propagation::Proceed
    });
    window.show_all();
    gtk::main();

    // Take the window off the screen, and free it, before going on.
    drop(webview);
    // SAFETY: the window is ours and not used after this.
    unsafe { window.destroy() };
    while gtk::events_pending() {
        gtk::main_iteration_do(false);
    }
    rx.try_recv()
        .map_err(|_| O2Error::WebView("WebView closed unexpectedly".into()))?
}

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
    // A test run never opens a login window (see `crate::testing`).
    if crate::testing::active() {
        return Err(O2Error::Auth("no login window in a test run".into()));
    }
    guarded(|| open_login_window(auth_url, title))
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
fn classify_redirect(url: &str) -> Option<Result<(String, String), String>> {
    if url.starts_with(LOGIN_ERROR_URL) {
        return Some(Err("Login was rejected by O2 Cloud".into()));
    }
    if !url.starts_with(LOGIN_REDIRECT_URL) && !url.starts_with(NATIVE_REDIRECT_URL) {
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
