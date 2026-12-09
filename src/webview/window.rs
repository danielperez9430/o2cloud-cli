//! The login window itself (wry: WebKitGTK on Linux, the system's
//! WebView elsewhere). Only in builds with the `login-window` feature.

use std::sync::mpsc;

#[cfg(not(target_os = "linux"))]
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::Window,
};
use wry::WebViewBuilder;
#[cfg(target_os = "macos")]
use wry::{
    dpi::{LogicalPosition, LogicalSize},
    Rect,
};

use super::classify_redirect;
use crate::error::O2Error;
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

        let builder = WebViewBuilder::new()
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
            });
        // macOS: `build` replaces the window's content view with wry's own
        // parent view. The next time the window resigns key (Cmd+Tab away),
        // winit's delegate casts that view back to its `WinitView` and
        // panics with "tried to access uninitialized instance variable",
        // inside AppKit: a panic that cannot unwind, so it aborts. Building
        // it as a child leaves winit's content view in place (wry #1318,
        // #1477). Give it the window's size at build time (wry's default
        // child bounds are 200x200) and resize it by hand after, in
        // `window_event`.
        #[cfg(target_os = "macos")]
        let webview = {
            let size = window.inner_size().to_logical::<f64>(window.scale_factor());
            builder
                .with_bounds(Rect {
                    position: LogicalPosition::new(0.0, 0.0).into(),
                    size: LogicalSize::new(size.width, size.height).into(),
                })
                .build_as_child(&window)
        };
        #[cfg(not(target_os = "macos"))]
        let webview = builder.build(&window);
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
        // A child WebView on macOS does not follow the window's size by
        // itself (wry only resizes it on Windows); keep it filling the
        // window.
        #[cfg(target_os = "macos")]
        if let WindowEvent::Resized(size) = event {
            if let (Some(webview), Some(window)) = (&self.webview, &self.window) {
                let size = size.to_logical::<f64>(window.scale_factor());
                let _ = webview.set_bounds(Rect {
                    position: LogicalPosition::new(0.0, 0.0).into(),
                    size: LogicalSize::new(size.width, size.height).into(),
                });
            }
            return;
        }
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
pub(super) fn open_login_window(auth_url: &str, title: &str) -> Result<(String, String), O2Error> {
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
pub(super) fn open_login_window(auth_url: &str, title: &str) -> Result<(String, String), O2Error> {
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
