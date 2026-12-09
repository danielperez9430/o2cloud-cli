use std::collections::{HashMap, HashSet};
use std::time::Duration;

use reqwest::{header, Client};
use serde::{Deserialize, Serialize};

use crate::config::AuthConfig;
use crate::error::O2Error;

/// Telefónica's OAuth authorization endpoint, where the login redirects.
const AUTHORIZE_URL_PREFIX: &str = "https://apiseg.telefonica.es/";

/// `url` (one of the consts here), or the same path on the test server
/// (see `crate::testing`).
fn real_or_test(url: &'static str) -> std::borrow::Cow<'static, str> {
    crate::testing::url(url)
}
/// The SAPI and website of the service in use (see `crate::service`).
fn base_url() -> std::borrow::Cow<'static, str> {
    real_or_test(crate::service::current().base_url())
}
/// Its separate host for binary uploads.
fn upload_url() -> std::borrow::Cow<'static, str> {
    real_or_test(crate::service::current().upload_url())
}
/// `Origin` sent by its web client. Applied per request to the web-style
/// calls only (session bootstrap, the web login exchange and SAPI calls
/// on a web session). It is deliberately *not* a default header: the
/// native app sends no `Origin`, and a default can't be removed for a
/// single request, so leaving it default would leak `Origin` into the
/// native token login (`/token` at Telefónica and `/sapi/login/oauth`)
/// and the token-based SAPI calls, which breaks them.
fn web_origin() -> &'static str {
    crate::service::current().base_url()
}
/// `referer` of a page of its website at `path` (`/` for the home page).
fn referer(path: &str) -> String {
    format!("{}{}", crate::service::current().base_url(), path)
}

/// The OpenID Connect endpoints of the optional token-login flow (the
/// one the mobile app uses) live in `crate::service`, per service: this
/// flow exchanges the code on the client side with an OAuth
/// `client_id`/`client_secret`, which the user must supply; see
/// `login_native`.
///
/// User-Agent of the mobile client. SAPI serves the JSON API to this UA;
/// a browser UA gets the HTML page instead. Used for the token login and
/// for SAPI calls that carry the `oauth` token.
const APP_USER_AGENT: &str = "omh ios client 4.0.1";

/// Per-request timeout applied to metadata/listing/login calls — never
/// to the raw upload/download of file bytes, which can legitimately take
/// much longer than this for large files.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Truncate `s` to at most `max` bytes without splitting a UTF-8 character.
fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// O2 Cloud's limits on names and nesting, measured live (2026-11-25):
/// a longer file name is `COM-1010` "Invalid filename", a longer folder
/// name `FOL-1000`, a deeper folder `FOL-1015`. A file name is limited in
/// UTF-8 bytes (129 `ñ`), a folder name in characters (255 `ñ` fit).
/// The root folder is level 0; folders can go 20 levels below it.
pub const MAX_FILE_NAME_BYTES: usize = 255;
pub const MAX_FOLDER_NAME_CHARS: usize = 255;
pub const MAX_FOLDER_LEVEL: usize = 20;

/// Why O2 Cloud won't take `name` as a file name, if it won't.
pub fn file_name_problem(name: &str) -> Option<String> {
    // O2 Cloud drops emoji and the like from names (see `o2_name`); one
    // made of nothing else ends up with no name, and is rejected.
    let stored = crate::util::o2_name(name);
    let stem = stored.rsplit_once('.').map_or(&*stored, |(stem, _)| stem);
    if stored != name && stem.trim().is_empty() {
        return Some(format!(
            "{} drops emoji and similar characters from names, and this one has \
             nothing else before its extension: rename it first",
            crate::service::name()
        ));
    }
    // The quotes wrapping it, or a final dot, taken off: nothing left.
    if let Some(stored) = crate::util::o2_renamed(name, false) {
        let stem = stored.rsplit_once('.').map_or(&*stored, |(stem, _)| stem);
        if stem.trim().is_empty() {
            return Some(format!(
                "{} takes the quotes around a name and a final dot off it, and nothing \
                 would be left of this one before its extension: rename it first",
                crate::service::name()
            ));
        }
    }
    (name.len() > MAX_FILE_NAME_BYTES).then(|| {
        format!(
            "the name is {} bytes long; {cloud} takes file names of up to {} bytes \
             (UTF-8: fewer characters if they have accents or are from other alphabets)",
            name.len(),
            MAX_FILE_NAME_BYTES,
            cloud = crate::service::name()
        )
    })
}

/// Why the service won't take an upload named `name`, if it won't: what
/// `file_name_problem` says, and a name ending in `.tmp` (any case), which
/// it refuses with `MED-1000` (checked live on O2 Cloud, 2026-12-09; one
/// with `.tmp` inside it goes up).
pub fn upload_name_problem(name: &str) -> Option<String> {
    file_name_problem(name).or_else(|| {
        name.to_lowercase().ends_with(".tmp").then(|| {
            format!(
                "{} doesn't take files whose name ends in .tmp: rename it first",
                crate::service::name()
            )
        })
    })
}

/// Why O2 Cloud won't take `name` as a folder name, if it won't.
pub fn folder_name_problem(name: &str) -> Option<String> {
    // Of nothing but emoji and the like: O2 Cloud would keep a folder
    // with no name at all (checked live).
    if crate::util::o2_name(name).trim().is_empty() && !name.trim().is_empty() {
        return Some(format!(
            "{} drops emoji and similar characters from names, and this one has \
             nothing else: rename it first",
            crate::service::name()
        ));
    }
    if crate::util::o2_renamed(name, true).is_some_and(|s| s.trim().is_empty()) {
        return Some(format!(
            "{} takes the quotes around a name off it, and this one has nothing else: \
             rename it first",
            crate::service::name()
        ));
    }
    let chars = name.chars().count();
    (chars > MAX_FOLDER_NAME_CHARS).then(|| {
        format!(
            "the name is {} characters long; {cloud} takes folder names of up to {}",
            chars,
            MAX_FOLDER_NAME_CHARS,
            cloud = crate::service::name()
        )
    })
}

/// The most folders an account can have, the root aside (measured: the
/// 10,001st, root included, is refused with `FOL-1035`). Folders in the
/// trash count until they're deleted for good.
pub const MAX_FOLDERS: usize = 10_000;

/// What a folder or rename error means, for the codes that don't say.
fn limit_hint(err: &SapiError) -> String {
    if err.is("FOL-1015") {
        format!(
            " — {cloud} allows at most {} levels of folders below the root",
            MAX_FOLDER_LEVEL,
            cloud = crate::service::name()
        )
    } else if err.is("COM-1010") {
        format!(
            " — the name may be too long: {cloud} takes file names of up to {} bytes",
            MAX_FILE_NAME_BYTES,
            cloud = crate::service::name()
        )
    } else if err.is("FOL-1035") {
        format!(
            " — the account has as many folders as {cloud} allows ({}), \
             counting those in the trash until they're deleted for good: \
             `o2cloud trash` lists them, `o2cloud trash empty` or `o2cloud trash rm <id>` frees them",
            MAX_FOLDERS, cloud = crate::service::name())
    } else if err.is("FOL-1036") {
        format!(
            " — too many items for one folder move or delete ({}'s limit is about 1,000; \
             `o2cloud quota --json` shows it): do it in smaller parts",
            crate::service::name()
        )
    } else {
        String::new()
    }
}

/// What an upload rejection of the file `name` means, for the codes that
/// look like something else. The server checks the content, not just the
/// name: tested with `.jpg` files, `MED-1050` is an empty file, one of
/// zeros or random bytes, or a HEIC named `.jpg`, and `MED-1000` a damaged
/// JPEG. Others' captures (MovistarWebDAVProxy, 2026-11) add: a name
/// ending in `.tmp` is `MED-1000` too, one starting with a dot `COM-1011`,
/// and `MED-1048` an account whose uploads are limited in size for now.
fn rejection_hint(err: &SapiError, name: &str) -> String {
    let cloud = crate::service::name();
    if err.is("MED-1050") {
        " — the server checks the content: the file is empty or damaged, \
         or its format doesn't match its extension (e.g. a HEIC photo named .jpg); \
         retrying won't help"
            .into()
    } else if err.is("MED-1000") && name.to_lowercase().ends_with(".tmp") {
        format!(" — {cloud} doesn't take files whose name ends in .tmp: rename it")
    } else if err.is("MED-1000") {
        " — the server couldn't read the file: it may be damaged or incomplete".into()
    } else if err.is("COM-1011") && name.starts_with('.') {
        format!(" — {cloud} doesn't take a file name that starts with a dot: rename it")
    } else if err.is("COM-1010") {
        " — the name may be too long: the server takes file names of up to 255 bytes".into()
    } else if err.is("MED-1048") {
        format!(
            " — {cloud} limits the size of uploads on this account for now (seen after \
             a lot of uploading): smaller files may still go up; try this one later"
        )
    } else {
        String::new()
    }
}

/// An error SAPI answered in its error envelope: its code, and the
/// text shown for it (see `sapi_error`).
#[derive(Debug, Clone, PartialEq)]
pub struct SapiError {
    pub code: Option<String>,
    pub text: String,
}

impl std::fmt::Display for SapiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl SapiError {
    fn is(&self, code: &str) -> bool {
        self.code.as_deref() == Some(code)
    }
}

/// An error the server answered with `status` and `body`: with the SAPI
/// code its body carries, if it is an error envelope.
fn status_error(status: reqwest::StatusCode, body: &str, message: String) -> O2Error {
    match (O2Error::api_status(status, message), sapi_error(body)) {
        (O2Error::Api(e), Some(sapi)) => O2Error::Api(crate::error::ApiError {
            code: sapi.code,
            ..e
        }),
        (e, _) => e,
    }
}

/// Extract the error from a SAPI error envelope, which the server can
/// send even with a 200 status:
/// `{"error":{"code":"PAPI-0000","message":"Unknown exception","parameters":[...]}}`.
/// Its text is e.g. `Unknown exception (PAPI-0000)`; `None` if `raw` is
/// not an error envelope.
fn sapi_error(raw: &str) -> Option<SapiError> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let error = value.get("error")?;
    let message = error
        .get("message")
        .and_then(|m| m.as_str())
        .unwrap_or("unknown error");
    let code = error.get("code").and_then(|c| c.as_str()).map(String::from);
    let mut text = match &code {
        Some(code) => format!("{} ({})", message, code),
        None => message.to_string(),
    };
    let params: Vec<&str> = error
        .get("parameters")
        .and_then(|p| p.as_array())
        .map(|a| a.iter().filter_map(|p| p["param"].as_str()).collect())
        .unwrap_or_default();
    if !params.is_empty() {
        text.push_str(&format!(" [params: {}]", params.join(", ")));
    }
    Some(SapiError { code, text })
}

/// Retries for a call SAPI answers with 429 (Too Many Requests) or 503
/// (Service Unavailable), waiting 1 s, 2 s and 4 s (plus jitter) unless
/// the server sends `Retry-After`.
/// Files per page of the media listing (the most SAPI returns).
pub const MEDIA_PAGE_SIZE: usize = 1000;
/// A `from` later than any server time: `changes_since` then reports
/// nothing, only the server's current time.
const FAR_FUTURE_MS: u64 = 1 << 52;
/// How far back each change-log query reaches before the last one, so a
/// change logged a little late isn't missed (they are applied twice).
const CHANGES_OVERLAP_MS: u64 = 60_000;
/// How long a file the change log reported is asked for again while the
/// server doesn't return it, before the whole account is listed instead.
pub(crate) const PENDING_FOR_SECS: u64 = 600;

/// Pages of the media listing asked for at once after the first. Up to
/// `MEDIA_PAGES_AT_ONCE - 1` empty pages past the end are asked for too.
const MEDIA_PAGES_AT_ONCE: usize = 4;

/// Whether a page of `got` items, asked for `asked`, may be cut by a page
/// size of the server's own rather than be the last one: shorter, but of
/// a round size (a multiple of 50). Then one more page is asked for; a
/// folder of 37 files costs no extra request.
fn may_be_capped(got: usize, asked: usize) -> bool {
    got > 0 && got < asked && got.is_multiple_of(50)
}

const BUSY_RETRIES: u32 = 3;
/// The most pages of 100 labels read (500,000 labels): a server that
/// always says there is more doesn't keep a run going forever.
const MAX_LABEL_PAGES: usize = 5_000;
/// Retries for a request that only reads (`action=get`) on any server
/// error (5xx): safe to repeat, and O2 Cloud has short outages (one of
/// about a minute and a half answered 500, or 200 with `FOL-1000`). With
/// the backoff, about 30 s in all.
const READ_RETRIES: u32 = 5;
/// Retries for a request that only reads whose connection dropped before
/// the answer (a Wi-Fi change, a reset).
const DROPPED_RETRIES: u32 = 3;
/// Retries for one that couldn't connect at all: one, as being offline
/// shouldn't take long to say.
const CONNECT_RETRIES: u32 = 1;
/// Longest `Retry-After` honoured, so a bad header can't stall the CLI.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// Retries for a call on a file SAPI is still validating, which it does
/// for a few seconds (~4–10 s) after an upload and reports as `MED-1017`.
/// How long a transfer may go without a byte moving before it is given
/// up: the connection is dead (a laptop asleep, a Wi-Fi change) though
/// never closed, and would otherwise wait for ever.
const STALL_TIMEOUT: Duration = Duration::from_secs(120);

/// How long to wait for the server's answer once a whole upload is sent
/// (it may check a large file first).
const UPLOAD_ANSWER_TIMEOUT: Duration = Duration::from_secs(600);

/// An upload's error, with what a stall may mean: Movistar Cloud, limiting
/// an account's upload size, stops reading the file rather than saying so
/// (`MED-1048`). Only before all of it was sent.
fn upload_stall_hint(e: O2Error, service: crate::service::Service, sent_all: bool) -> O2Error {
    match e {
        O2Error::Stalled(message) if service == crate::service::Service::Movistar && !sent_all => {
            O2Error::Stalled(format!(
                "{} (Movistar Cloud also stops reading an upload when it limits the size of \
                 this account's uploads, as it does for a while after a lot of uploading: a \
                 smaller file may still go up)",
                message
            ))
        }
        e => e,
    }
}

/// The error for a transfer that stopped moving for `after`.
fn stalled(what: &str, after: Duration) -> O2Error {
    O2Error::Stalled(format!(
        "The {} stalled: nothing arrived or left for {} s (the connection seems \
         dead); run the command again to carry on",
        what,
        after.as_secs()
    ))
}

/// `fut`, or a stalled error if it takes longer than `limit`.
async fn within<T>(
    limit: Duration,
    what: &str,
    fut: impl std::future::Future<Output = Result<T, O2Error>>,
) -> Result<T, O2Error> {
    tokio::time::timeout(limit, fut)
        .await
        .unwrap_or_else(|_| Err(stalled(what, limit)))
}

/// When a transfer last moved a byte, and whether all of it has been
/// sent, for `watched`.
#[derive(Clone)]
struct Progress {
    start: std::time::Instant,
    /// Milliseconds since `start` of the last move.
    last: std::sync::Arc<std::sync::atomic::AtomicU64>,
    sent_all: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Progress {
    fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
            last: Default::default(),
            sent_all: Default::default(),
        }
    }

    /// Something moved now.
    fn touch(&self) {
        let ms = self.start.elapsed().as_millis() as u64;
        self.last.store(ms, std::sync::atomic::Ordering::Relaxed);
    }

    /// All of it has been sent: from now on, waiting for the answer.
    fn finish(&self) {
        self.touch();
        self.sent_all
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether all of it was sent.
    fn all_sent(&self) -> bool {
        self.sent_all.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn idle(&self) -> Duration {
        let last = self.last.load(std::sync::atomic::Ordering::Relaxed);
        self.start
            .elapsed()
            .saturating_sub(Duration::from_millis(last))
    }
}

/// Run `fut` (a transfer whose bytes `progress` follows), giving it up if
/// nothing moves for `stall` while it's being sent, or if no answer comes
/// within `answer` once all of it was sent.
async fn watched<T>(
    fut: impl std::future::Future<Output = Result<T, O2Error>>,
    what: &str,
    progress: &Progress,
    stall: Duration,
    answer: Duration,
) -> Result<T, O2Error> {
    tokio::pin!(fut);
    let tick = (stall / 4).min(Duration::from_secs(1));
    loop {
        tokio::select! {
            result = &mut fut => return result,
            _ = tokio::time::sleep(tick) => {
                let sent_all = progress.sent_all.load(std::sync::atomic::Ordering::Relaxed);
                let limit = if sent_all { answer } else { stall };
                if progress.idle() > limit {
                    return Err(stalled(what, limit));
                }
            }
        }
    }
}

const VALIDATION_RETRIES: u32 = 8;
const VALIDATION_RETRY_DELAY: Duration = Duration::from_millis(1500);

/// The error for a login or renewal that brought no session. The server
/// failing (5xx, 429) is a server error, worth trying again later (exit
/// 7); anything else is the login being refused (exit 4).
fn no_session_error(
    status: u16,
    content_type: &str,
    location: &str,
    set_cookie_names: &[String],
    raw_body: &str,
) -> O2Error {
    let what = sapi_error(raw_body)
        .map(|e| e.text)
        .unwrap_or_else(|| truncate_utf8(raw_body, 300).into());
    if status >= 500 || status == 429 {
        return O2Error::Api(crate::error::ApiError {
            status: Some(status),
            code: sapi_error(raw_body).and_then(|e| e.code),
            message: format!("SAPI login failed (status {}): {}", status, what),
        });
    }
    O2Error::Auth(format!(
        "SAPI login returned no session (status {}, content-type {:?}, \
         location {:?}, set-cookie {:?}): {}",
        status, content_type, location, set_cookie_names, what
    ))
}

/// Whether `err` is SAPI's "media not validated yet" (`MED-1017`).
pub(crate) fn is_validating(err: &O2Error) -> bool {
    err.sapi_code() == Some("MED-1017")
}

/// Run `call`, retrying while SAPI is still validating a just-uploaded
/// file (`MED-1017`), so `rm`, `mv` or `cp` right after an upload work.
async fn retry_while_validating<T, F, Fut>(mut call: F) -> Result<T, O2Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, O2Error>>,
{
    let mut attempt = 0;
    loop {
        match call().await {
            Err(e) if is_validating(&e) && attempt < VALIDATION_RETRIES => {
                attempt += 1;
                let fields = crate::events::retry_fields(
                    "validating",
                    attempt,
                    Some(VALIDATION_RETRY_DELAY),
                    None,
                    Some("MED-1017"),
                );
                crate::events::emit("retry", fields.clone());
                crate::log::debug(
                    "retry",
                    "file still being validated (MED-1017); trying again",
                    fields,
                );
                tokio::time::sleep(crate::testing::wait(VALIDATION_RETRY_DELAY)).await;
            }
            result => return result,
        }
    }
}

/// Whether a request creates something on the server (a folder, a
/// copy, a link…), which SAPI does with `action=save` or `action=copy`.
/// A 503 can come from a gateway after the server acted, so such a
/// request isn't retried on 503: it could make a duplicate.
fn creates_something(req: &reqwest::Request) -> bool {
    req.url()
        .query_pairs()
        .any(|(k, v)| k == "action" && (v == "save" || v == "copy"))
}

/// Whether a request only reads (`get`, `get-storage-space`,
/// `list-media-sets`), so repeating it is safe.
fn only_reads(req: &reqwest::Request) -> bool {
    req.url().query_pairs().any(|(k, v)| {
        k == "action" && (v == "get" || v == "get-storage-space" || v == "list-media-sets")
    })
}

/// Whether to try a request again after `status`: when busy (see
/// `is_busy`), or on any server error if it only reads.
fn worth_retrying(status: reqwest::StatusCode, creates: bool, reads: bool) -> bool {
    is_busy(status, creates) || (reads && status.is_server_error())
}

/// Whether `status` means "busy, try again": 429 (the request was
/// refused, so retrying is always safe), or 503 unless the request
/// `creates` something.
fn is_busy(status: reqwest::StatusCode, creates: bool) -> bool {
    status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || (status == reqwest::StatusCode::SERVICE_UNAVAILABLE && !creates)
}

/// Wait before busy retry number `retry` (0-based): the server's
/// `Retry-After` in seconds if it sent one, else exponential backoff.
fn busy_wait(resp: &reqwest::Response, retry: u32) -> Duration {
    let retry_after = resp
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| Duration::from_secs(s).min(MAX_RETRY_AFTER));
    retry_after.unwrap_or_else(|| backoff(retry))
}

/// Wait before retry number `retry` (0-based): 1, 2, 4… s, plus a little
/// jitter so parallel requests don't come back all at once.
fn backoff(retry: u32) -> Duration {
    let jitter = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() % 400)
        .unwrap_or(0);
    Duration::from_secs(1 << retry) + Duration::from_millis(100 + jitter as u64)
}

/// Whether `e` means the request never got an answer through, quickly:
/// the connection failed or dropped. Worth trying again for a request
/// that only reads. Not a timeout (it already waited a minute), a refused
/// redirect nor a malformed request.
fn connection_dropped(e: &reqwest::Error) -> bool {
    !e.is_builder()
        && !e.is_redirect()
        && !e.is_status()
        && !e.is_timeout()
        && (e.is_connect() || e.is_request())
}

/// The `upload/<kind>` route SAPI wants for a file's metadata changes:
/// photos, music and videos each have their own, and the generic `file`
/// one is refused for them. Checked against real uploads; extensions
/// not listed here are generic for SAPI (`update_file` falls back to
/// `file` anyway if a guess is wrong).
fn media_kind(name: &str) -> &'static str {
    let ext = match name.rsplit_once('.') {
        Some((_, ext)) => ext.to_ascii_lowercase(),
        None => return "file",
    };
    match ext.as_str() {
        "mp3" | "m4a" | "wav" => "audio",
        "mp4" => "video",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" => "picture",
        _ => "file",
    }
}

/// `media` in one order whether it came from the cache or the server:
/// by name ignoring case (about how the server lists them), then by exact
/// name and ID. Output that keeps this order (`find`, files with the same
/// name in `ls`) is then the same either way.
fn in_listing_order(mut media: Vec<MediaItem>) -> Vec<MediaItem> {
    crate::cache::sort(&mut media);
    media
}

/// What `changes_since` found.
#[derive(Debug, Default, PartialEq)]
struct Changes {
    /// Server time of the query: where the next one starts.
    requesttime: u64,
    /// Files added, changed, moved or renamed (`N` and `U`).
    changed: Vec<u64>,
    /// Files deleted (`D`).
    deleted: Vec<u64>,
    /// A kind of item it doesn't know, which might be a file.
    unknown: Option<String>,
}

/// Kinds of item in the change log that are files.
const FILE_KINDS: &[&str] = &["picture", "video", "audio", "file", "document"];
/// Kinds of item in the change log that aren't (folders are listed afresh
/// by every command; labels, tags, albums and public links aren't used).
const OTHER_KINDS: &[&str] = &[
    "folder", "label", "tag", "mediaset", "album", "playlist", "link",
];

/// Parse a `/sapi/profile/changes` response:
/// `{"requesttime":…,"data":{"picture":{"U":[ids],"D":[ids]},"folder":{…},
/// "changes":[{"type":"profile"},…]}}`.
fn parse_changes(raw: &str) -> Result<Changes, O2Error> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
        O2Error::Parse(format!(
            "Failed to parse changes: {} — body: {}",
            e,
            truncate_utf8(raw, 300)
        ))
    })?;
    let requesttime = v["requesttime"].as_u64().ok_or_else(|| {
        O2Error::Parse(format!(
            "changes without requesttime: {}",
            truncate_utf8(raw, 300)
        ))
    })?;
    let mut changes = Changes {
        requesttime,
        ..Default::default()
    };
    let Some(data) = v.get("data").and_then(|d| d.as_object()) else {
        return Ok(changes);
    };
    for (kind, ops) in data {
        // `changes` lists account settings that changed, not items.
        let Some(ops) = ops.as_object() else { continue };
        if OTHER_KINDS.contains(&kind.as_str()) {
            continue;
        }
        if !FILE_KINDS.contains(&kind.as_str()) {
            changes.unknown = Some(kind.clone());
            continue;
        }
        for (op, ids) in ops {
            let ids = ids
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_u64().or_else(|| id.as_str()?.parse().ok()));
            match op.as_str() {
                "N" | "U" => changes.changed.extend(ids),
                "D" => changes.deleted.extend(ids),
                _ => changes.unknown = Some(format!("{kind}:{op}")),
            }
        }
    }
    Ok(changes)
}

/// The folder list from a `/sapi/media/folder?action=get` response.
fn parse_folders(status: reqwest::StatusCode, raw_body: &str) -> Result<Vec<FolderEntry>, O2Error> {
    if !status.is_success() {
        return Err(status_error(
            status,
            raw_body,
            format!(
                "Get folders failed (status {}): {}",
                status,
                truncate_utf8(raw_body, 300)
            ),
        ));
    }

    // An outage answer (`FOL-1000`) still there after the retries: the
    // server's failure, worth trying again, not a malformed list.
    if let Some(err) = sapi_error(raw_body) {
        return Err(O2Error::api_sapi(
            &err,
            format!("Get folders failed: {}", err),
        ));
    }

    #[derive(Deserialize)]
    struct FolderData {
        folders: Vec<FolderEntry>,
    }

    let body: RawResponse<FolderData> = serde_json::from_str(raw_body).map_err(|e| {
        O2Error::Parse(format!(
            "Failed to parse folder list: {} — body: {}",
            e,
            truncate_utf8(raw_body, 300)
        ))
    })?;
    Ok(body.data.folders)
}

/// Requests sent so far, counted for `O2CLOUD_TRACE`.
static REQUESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether `O2CLOUD_TRACE` is set: each request is then logged to stderr
/// (method, host, path, SAPI `action`, status, time), and `main` prints
/// how many there were. Query strings, headers and bodies are left out:
/// they hold the session keys.
pub fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("O2CLOUD_TRACE").is_some_and(|v| !v.is_empty() && v != "0"))
}

/// How many requests this run has sent.
pub fn requests_sent() -> usize {
    REQUESTS.load(std::sync::atomic::Ordering::Relaxed)
}

/// `send`, logged when `tracing()`.
trait SendTraced {
    async fn send_traced(self) -> Result<reqwest::Response, reqwest::Error>;
}

impl SendTraced for reqwest::RequestBuilder {
    async fn send_traced(self) -> Result<reqwest::Response, reqwest::Error> {
        // A test run sends nothing but to the mock server (see
        // `crate::testing`): anything else is a bug in the switch, and
        // stops the run before it goes out.
        let this = if crate::testing::active() {
            let (client, req) = self.build_split();
            let req = req.map_err(reqwest::Error::without_url)?;
            assert!(
                crate::testing::allowed(req.url()),
                "a test run tried to reach {}",
                req.url().host_str().unwrap_or("?")
            );
            reqwest::RequestBuilder::from_parts(client, req)
        } else {
            self
        };
        let n = REQUESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let logged = crate::log::enabled(crate::log::Level::Debug);
        if !tracing() && !logged {
            return this.send().await.map_err(reqwest::Error::without_url);
        }
        let (client, req) = this.build_split();
        let req = req.map_err(reqwest::Error::without_url)?;
        let url = req.url();
        let action = url
            .query_pairs()
            .find(|(k, _)| k == "action")
            .map(|(_, v)| format!("?action={}", v))
            .unwrap_or_default();
        // Signed download URLs carry a token in the path too.
        let path = if url.path().starts_with("/sapi/") {
            url.path().to_string()
        } else {
            "/…".to_string()
        };
        let label = format!(
            "{} {}{}{}",
            req.method(),
            url.host_str().unwrap_or("?"),
            path,
            action
        );
        let start = std::time::Instant::now();
        // Never the URL in an error: it carries the session key.
        let resp = client
            .execute(req)
            .await
            .map_err(reqwest::Error::without_url);
        let ms = start.elapsed().as_millis();
        if tracing() {
            match &resp {
                Ok(r) => eprintln!(
                    "[trace #{}] {} → {} in {} ms",
                    n,
                    label,
                    r.status().as_u16(),
                    ms
                ),
                Err(e) => eprintln!("[trace #{}] {} → error after {} ms: {}", n, label, ms, e),
            }
        }
        if logged {
            let fields = match &resp {
                Ok(r) => serde_json::json!({
                    "req": n, "status": r.status().as_u16(), "ms": ms as u64,
                    "bytes": r.content_length(),
                }),
                Err(e) => serde_json::json!({ "req": n, "ms": ms as u64, "error": e.to_string() }),
            };
            crate::log::debug("http", &label, fields);
        }
        resp
    }
}

/// Generate a random device ID in the format used by the web client:
/// `web-` followed by 32 hex characters.
pub fn generate_device_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut id = String::from("web-");
    for _ in 0..2 {
        // Each `RandomState` is seeded with fresh random keys.
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(nanos);
        id.push_str(&format!("{:016x}", hasher.finish()));
    }
    id
}

/// Generate a device ID in the mobile app's format: `ipad-omh-` followed
/// by the standard base64 of 16 random bytes (on macOS the app presents
/// itself as an iPad). The native (token) login uses this so the session
/// it opens matches what the server links for an app client.
pub fn generate_native_device_id() -> String {
    use base64::Engine;
    let bytes = random_bytes(16);
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("ipad-omh-{}", b64)
}

/// Value of the cookie `name` from the response's `Set-Cookie` headers.
fn set_cookie_value(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::SET_COOKIE).iter().find_map(|v| {
        let (key, rest) = v.to_str().ok()?.split_once('=')?;
        (key.trim() == name).then(|| rest.split(';').next().unwrap_or("").to_string())
    })
}

/// `n` random bytes from the OS (`/dev/urandom`), with a non-cryptographic
/// fallback so a build without that device still works.
fn random_bytes(n: usize) -> Vec<u8> {
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let mut buf = vec![0u8; n];
        if f.read_exact(&mut buf).is_ok() {
            return buf;
        }
    }
    use std::hash::{BuildHasher, Hasher};
    let mut out = Vec::with_capacity(n + 8);
    while out.len() < n {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        out.extend_from_slice(&h.finish().to_le_bytes());
    }
    out.truncate(n);
    out
}

fn base64url_nopad(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// A PKCE pair: the `code_verifier` to keep and the S256 `code_challenge`
/// to send in the authorization request.
fn pkce_pair() -> (String, String) {
    use sha2::{Digest, Sha256};
    let verifier = base64url_nopad(&random_bytes(32)); // 43 unreserved chars
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    let challenge = base64url_nopad(&hasher.finalize());
    (verifier, challenge)
}

/// Random UUID-shaped `nonce` for the OIDC authorization request.
fn random_nonce() -> String {
    let b = random_bytes(16);
    format!(
        "{}-{}-{}-{}-{}",
        hex_of(&b[0..4]),
        hex_of(&b[4..6]),
        hex_of(&b[6..8]),
        hex_of(&b[8..10]),
        hex_of(&b[10..16])
    )
    .to_uppercase()
}

/// The mobile-app OAuth authorize URL for `service`, plus the PKCE
/// verifier to complete the flow. Both services' authorize endpoints
/// require PKCE and accept a nonce (confirmed live); only the endpoint and
/// redirect URI differ. Pure (bar the random state/verifier/nonce), so it
/// is testable per service without touching the global current service.
fn oidc_authorize_url_for(
    service: crate::service::Service,
    client_id: &str,
) -> Result<(String, String, String), O2Error> {
    let (verifier, challenge) = pkce_pair();
    let state = hex_of(&random_bytes(7)); // 14 hex chars, as the app sends
    let mut url = url::Url::parse(&real_or_test(service.oidc_authorize_url()))
        .map_err(|e| O2Error::Auth(format!("bad authorize URL: {}", e)))?;
    url.query_pairs_mut()
        .append_pair("state", &state)
        .append_pair("scope", "openid")
        .append_pair("access_type", "offline")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", service.oidc_redirect_uri())
        .append_pair("response_type", "code")
        .append_pair("acr_values", "2")
        .append_pair("nonce", &random_nonce())
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    Ok((url.to_string(), verifier, state))
}

/// O2 Cloud API client.
///
/// Holds a `reqwest::Client` with cookie storage enabled so that
/// JSESSIONID cookies are preserved across requests.  Headers are
/// set to mimic the official O2 Cloud desktop app (QtWebEngine).
pub struct O2Client {
    client: Client,
    /// Same cookie jar as `client`, but never follows redirects — the
    /// OAuth login steps need to read the `Location` / `Set-Cookie` of
    /// the 302 responses themselves.
    no_redirect: Client,
    device_id: String,
    /// The folder list `check_session` fetched, handed to the next
    /// `get_all_folders` call instead of asking for it again.
    prefetched_folders: std::sync::Mutex<Option<Vec<FolderEntry>>>,
}

impl O2Client {
    /// Create a new API client with browser-matching defaults. `device_id`
    /// should be the one stored with the session; pass `""` to generate a
    /// new one (e.g. for a fresh login).
    pub fn new(device_id: &str) -> Result<Self, O2Error> {
        // Only headers common to both the web and native identities live
        // here. The browser `User-Agent` is a safe default: the native
        // calls override it cleanly with `APP_USER_AGENT` (reqwest keeps
        // the per-request value and does not duplicate it). `Origin` is
        // *not* a default — see `web_origin` — because the native app
        // sends none and a default header can't be dropped per request.
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::USER_AGENT,
            header::HeaderValue::from_static(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 26_5_1) AppleWebKit/537.36 \
                 (KHTML, like Gecko) QtWebEngine/5.15.2 Chrome/83.0.4103.122 Safari/537.36",
            ),
        );
        headers.insert(header::ACCEPT, header::HeaderValue::from_static("*/*"));
        headers.insert(
            header::ACCEPT_LANGUAGE,
            header::HeaderValue::from_static("es"),
        );

        let device_id = if device_id.is_empty() {
            generate_device_id()
        } else {
            device_id.to_string()
        };

        let jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
        // A test run (see `crate::testing`): no proxy, the real hosts
        // resolve to this machine, and redirects only to the mock server.
        let builder = || {
            // A redirect never sends the URL it came from as `Referer`:
            // SAPI's carry the session's `validationkey`, and a download's
            // its signature. (The page `referer`s set here stay.) Outside
            // a test run, only HTTPS: a redirect can't go to plain HTTP.
            let mut b = Client::builder()
                .referer(false)
                .https_only(!crate::testing::active());
            if crate::testing::active() {
                let here = std::net::SocketAddr::from(([127, 0, 0, 1], 9));
                for host in crate::testing::REAL_HOSTS {
                    b = b.resolve(host, here);
                }
                b = b
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::custom(|attempt| {
                        if !crate::testing::allowed(attempt.url()) {
                            attempt.error("a test run only talks to the mock server")
                        } else if attempt.previous().len() >= 10 {
                            attempt.error("too many redirects")
                        } else {
                            attempt.follow()
                        }
                    }));
            }
            b
        };
        let client = builder()
            .cookie_provider(jar.clone())
            .default_headers(headers.clone())
            .connect_timeout(Duration::from_secs(15))
            .build()?;
        let no_redirect = builder()
            .cookie_provider(jar)
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;

        Ok(Self {
            client,
            no_redirect,
            device_id,
            prefetched_folders: std::sync::Mutex::new(None),
        })
    }

    /// The device ID sent as `x-deviceid`; persisted with the session.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Initialise the session by fetching the home page, as the web
    /// client does.
    ///
    /// This is required to obtain a `JSESSIONID` cookie from the server
    /// before making any SAPI calls — CloudFront blocks requests that
    /// lack a valid session cookie.
    pub async fn init_session(&self) -> Result<Option<String>, O2Error> {
        let url = format!("{}/", base_url());

        let resp = self
            .client
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .header("x-deviceid", &self.device_id)
            .header(header::ORIGIN, web_origin())
            .header("referer", referer("/"))
            .header("sec-fetch-site", "same-origin")
            .header("sec-fetch-mode", "cors")
            .header("sec-fetch-dest", "empty")
            .send_traced()
            .await?;

        // Extract the new JSESSIONID from Set-Cookie
        let new_jsessionid = set_cookie_value(resp.headers(), "JSESSIONID");

        // Drain the response body so the connection is reusable.
        let _ = resp.text().await?;
        Ok(new_jsessionid)
    }

    /// Check whether the stored session is still valid by probing an
    /// authenticated endpoint.  Returns `Ok(false)` only on a 401;
    /// other non-2xx statuses are treated as transient and don't block.
    /// Network failures are returned as errors, so being offline doesn't
    /// trigger a re-login (and its login window).
    pub async fn is_session_valid(&self, auth: &AuthConfig) -> Result<bool, O2Error> {
        let url = format!("{}/sapi/profile/role", base_url());
        let req = self
            .client
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("action", "get"), ("validationkey", &auth.validationkey)]);
        let resp = self.send_sapi_any_status(req, auth).await?;
        let status = resp.status();
        let _ = resp.text().await?;
        Ok(status != reqwest::StatusCode::UNAUTHORIZED)
    }

    /// Whether the service takes these cookies as a session, for a login
    /// with them: only an answer it gave says so (a 2xx JSON with no
    /// error: yes; 401 or a SAPI error: no). Anything else (a 5xx, a
    /// firewall's 403, an HTML page) can't tell, and is an error, so that
    /// mistyped cookies are never saved over a session that works.
    pub async fn accepts_session(&self, auth: &AuthConfig) -> Result<bool, O2Error> {
        let url = format!("{}/sapi/profile/role", base_url());
        let req = self
            .client
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("action", "get"), ("validationkey", &auth.validationkey)]);
        let resp = self.send_sapi_any_status(req, auth).await?;
        let status = resp.status();
        let body = resp.text().await?;
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Ok(false);
        }
        let json = serde_json::from_str::<serde_json::Value>(&body).ok();
        match json {
            Some(_) if status.is_success() => Ok(sapi_error(&body).is_none()),
            _ => Err(O2Error::api_status(
                status,
                format!(
                    "couldn't check the session cookies with {} (status {}, {}); nothing was \
                     saved: try again",
                    crate::service::name(),
                    status.as_u16(),
                    if json.is_some() {
                        "an error"
                    } else {
                        "not its API's answer"
                    }
                ),
            )),
        }
    }

    /// Renew the session silently with the stored OAuth token, without a
    /// new SMS code. Posts the token to `/sapi/login/oauth?action=login`,
    /// the same endpoint the first native login uses, and reads the fresh
    /// `JSESSIONID` / `validationKey` from the redirect's cookies.
    ///
    /// The renewal token does not rotate (the server keeps accepting the
    /// same one until the embedded `id_token` expires), so the stored
    /// `access_token` is carried over unchanged.
    pub async fn silent_login(&self, auth: &AuthConfig) -> Result<LoginResponse, O2Error> {
        let auth_header = auth
            .sapi_auth_header()
            .ok_or_else(|| O2Error::Auth("no stored token for silent renewal".into()))?;

        let session = self
            .sapi_oauth_session(&auth_header, Some((&auth.jsessionid, &auth.validationkey)))
            .await?;

        Ok(LoginResponse {
            // The renewal returns the token again (same one, refreshed
            // `lastrefreshdate`); keep the stored one if it is absent.
            access_token: session
                .access_token
                .unwrap_or_else(|| auth.access_token.clone()),
            jsessionid: session.jsessionid,
            validationkey: session.validationkey,
            encryption_token: session
                .encryption_token
                .unwrap_or_else(|| auth.encryption_token.clone()),
        })
    }

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    /// Attach per-request headers that CloudFront / WAF expects from a
    /// browser client: device ID, referer, and Sec-Fetch metadata.  Also
    /// applies `REQUEST_TIMEOUT` — every caller of this helper is a small
    /// metadata/auth exchange, never a raw file transfer.
    fn with_device_headers(
        &self,
        builder: reqwest::RequestBuilder,
        path: &str,
    ) -> reqwest::RequestBuilder {
        builder
            .timeout(REQUEST_TIMEOUT)
            .header("x-deviceid", &self.device_id)
            .header(header::ORIGIN, web_origin())
            .header("referer", referer(path))
            .header("sec-fetch-site", "same-origin")
            .header("sec-fetch-mode", "cors")
            .header("sec-fetch-dest", "empty")
    }

    /// Attach headers for SAPI calls (list, upload, download): device ID,
    /// session cookie and, for legacy sessions, the OAuth token.  These
    /// mimic the official desktop client (`omh macos client`) rather
    /// than the web client, because SAPI endpoints reject web-style
    /// Sec-Fetch / Referer headers.
    fn with_sapi_headers(
        &self,
        builder: reqwest::RequestBuilder,
        auth: &AuthConfig,
    ) -> reqwest::RequestBuilder {
        use std::time::{SystemTime, UNIX_EPOCH};
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let req_id = format!("{:016x}", now);
        let builder = builder
            .header("x-deviceid", &self.device_id)
            .header("x-request-id", req_id)
            .header("cookie", format!("JSESSIONID={}", auth.jsessionid));
        // The web client authenticates with the session cookie and
        // validationkey alone; only token sessions carry an OAuth header,
        // and SAPI serves those the JSON API only under the app's UA.
        //
        // `Origin` goes out on the web session (where the browser sends
        // it) but not on the native token session: the app identifies as
        // `APP_USER_AGENT` and sends no `Origin`, and mixing the two can
        // get the request rejected.
        match auth.sapi_auth_header() {
            Some(h) => builder
                .header(header::USER_AGENT, APP_USER_AGENT)
                .header("authorization", h),
            None => builder.header(header::ORIGIN, web_origin()),
        }
    }

    /// Send a SAPI request with `with_sapi_headers`, retrying it while
    /// the server answers 429, or 503 for a request that doesn't create
    /// anything (see `creates_something`). A streamed body (an upload)
    /// can't be replayed, so such a request is sent only once;
    /// `upload_file` retries it itself.
    /// A 401 is `O2Error::SessionExpired`, so a long command (e.g. an
    /// `upload-dir`) can stop instead of failing every remaining file.
    async fn send_sapi(
        &self,
        builder: reqwest::RequestBuilder,
        auth: &AuthConfig,
    ) -> Result<reqwest::Response, O2Error> {
        let resp = self.send_sapi_any_status(builder, auth).await?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(O2Error::SessionExpired);
        }
        Ok(resp)
    }

    /// `send_sapi`, returning a 401 like any other status (for the
    /// session checks).
    async fn send_sapi_any_status(
        &self,
        builder: reqwest::RequestBuilder,
        auth: &AuthConfig,
    ) -> Result<reqwest::Response, O2Error> {
        let builder = self.with_sapi_headers(builder, auth);
        let built = builder.try_clone().and_then(|b| b.build().ok());
        let creates = built.as_ref().is_some_and(creates_something);
        let reads = built.as_ref().is_some_and(only_reads);
        let retries = if reads { READ_RETRIES } else { BUSY_RETRIES };
        let mut retry = 0;
        let mut dropped = 0;
        loop {
            let Some(attempt) = builder.try_clone() else {
                return Ok(builder.send_traced().await?);
            };
            let resp = match attempt.send_traced().await {
                Ok(resp) => resp,
                Err(e)
                    if reads
                        && connection_dropped(&e)
                        && dropped
                            < if e.is_connect() {
                                CONNECT_RETRIES
                            } else {
                                DROPPED_RETRIES
                            } =>
                {
                    let wait = backoff(dropped);
                    dropped += 1;
                    let fields =
                        crate::events::retry_fields("connection", dropped, Some(wait), None, None);
                    crate::events::emit("retry", fields.clone());
                    crate::log::info("retry", &format!("no answer ({e}); trying again"), fields);
                    tokio::time::sleep(crate::testing::wait(wait)).await;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if !worth_retrying(resp.status(), creates, reads) || retry >= retries {
                return Ok(resp);
            }
            let wait = busy_wait(&resp, retry);
            retry += 1;
            let status = resp.status().as_u16();
            crate::events::emit(
                "retry",
                crate::events::retry_fields(
                    if matches!(status, 429 | 503) {
                        "busy"
                    } else {
                        "server"
                    },
                    retry,
                    Some(wait),
                    Some(status),
                    None,
                ),
            );
            crate::log::info(
                "retry",
                "server busy or failing; trying again",
                serde_json::json!({
                    "status": resp.status().as_u16(), "attempt": retry, "wait_ms": wait.as_millis() as u64,
                }),
            );
            tokio::time::sleep(crate::testing::wait(wait)).await;
        }
    }

    // ------------------------------------------------------------------
    // System Information
    // ------------------------------------------------------------------

    /// Fetch system / server information.
    ///
    /// `GET /sapi/system/information?action=get`
    #[allow(dead_code)]
    pub async fn system_information(&self) -> Result<SystemInfo, O2Error> {
        let url = format!("{}/sapi/system/information", base_url());
        let req = self.client.get(&url).query(&[("action", "get")]);

        let resp = self
            .with_device_headers(req, "/sapi/system/information")
            .send_traced()
            .await?;

        let body: RawResponse<SystemInfo> = resp.json().await?;
        Ok(body.data)
    }

    // ------------------------------------------------------------------
    // Login (OAuth2 + PKCE, handled server-side)
    // ------------------------------------------------------------------

    /// Start the web login flow.
    ///
    /// `GET /sapi/oauth/pkce/authorize?platform=web&deviceid=<id>`
    ///
    /// O2 Cloud generates the PKCE challenge, stores it in the current
    /// session (`JSESSIONID`, from `init_session`) and redirects to the
    /// Telefónica authorization page, whose URL is returned. The user
    /// enters their phone number and SMS code there.
    pub async fn start_oauth_login(&self) -> Result<String, O2Error> {
        let url = format!("{}/sapi/oauth/pkce/authorize", base_url());
        let resp = self
            .no_redirect
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("platform", "web"), ("deviceid", &self.device_id)])
            .header(header::ORIGIN, web_origin())
            .header("referer", referer("/"))
            .send_traced()
            .await?;

        let status = resp.status();
        let location = resp
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let raw_body = resp.text().await.unwrap_or_default();

        match location {
            Some(loc) if status.is_redirection() && loc.starts_with(AUTHORIZE_URL_PREFIX) => {
                Ok(loc)
            }
            _ => Err(O2Error::Auth(format!(
                "Could not start login (status {}): {}",
                status,
                sapi_error(&raw_body)
                    .map(|e| e.text)
                    .unwrap_or_else(|| truncate_utf8(&raw_body, 300).into())
            ))),
        }
    }

    /// Finish the web login flow by handing the authorization code from
    /// the Telefónica redirect back to O2 Cloud, in the same session that
    /// started it.
    ///
    /// `GET /sapi/login/oauth?code=...&state=...`
    ///
    /// The server exchanges the code and answers with a redirect that
    /// sets the `JSESSIONID` and `validationKey` cookies.
    pub async fn complete_oauth_login(
        &self,
        code: &str,
        state: &str,
    ) -> Result<SessionTokens, O2Error> {
        let url = format!("{}/sapi/login/oauth", base_url());
        let resp = self
            .no_redirect
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("code", code), ("state", state)])
            .header(header::ORIGIN, web_origin())
            .header("referer", crate::service::current().login_page())
            .send_traced()
            .await?;

        let status = resp.status();
        let jsessionid = set_cookie_value(resp.headers(), "JSESSIONID");
        let validationkey = set_cookie_value(resp.headers(), "validationKey");
        let raw_body = resp.text().await.unwrap_or_default();

        match (jsessionid, validationkey) {
            (Some(jsessionid), Some(validationkey)) if !validationkey.is_empty() => {
                Ok(SessionTokens {
                    jsessionid,
                    validationkey,
                })
            }
            _ => Err(O2Error::Auth(format!(
                "Login failed (status {}): {}",
                status,
                sapi_error(&raw_body).map(|e| e.text).unwrap_or_else(|| {
                    format!(
                        "no session returned by {}",
                        crate::service::current().name()
                    )
                })
            ))),
        }
    }

    /// Build the authorization URL for the mobile-app OAuth flow, plus the
    /// PKCE verifier needed to complete it. The caller opens the URL in the
    /// login window and intercepts the redirect back to `clientoauth.html`.
    ///
    /// Returns `(authorize_url, code_verifier, state)`.
    pub fn build_oidc_authorize_url(
        &self,
        client_id: &str,
    ) -> Result<(String, String, String), O2Error> {
        oidc_authorize_url_for(crate::service::current(), client_id)
    }

    /// Complete the mobile-app OAuth flow: exchange the authorization code
    /// for OIDC tokens at Telefónica (client-side, with the caller-supplied
    /// `client_id`/`client_secret`), then open a SAPI session with them.
    ///
    /// The returned `LoginResponse.access_token` is the token wrapper that
    /// renews the session later without a new SMS code (`silent_login`).
    pub async fn login_native(
        &self,
        code: &str,
        code_verifier: &str,
        client_id: &str,
        client_secret: &str,
    ) -> Result<LoginResponse, O2Error> {
        // 1. Exchange the code for OIDC tokens at Telefónica. The client
        //    id/secret go in the body (not a header), as both apps do.
        let service = crate::service::current();
        let token_resp = self
            .client
            .post(real_or_test(service.oidc_token_url()).as_ref())
            .timeout(REQUEST_TIMEOUT)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", service.oidc_redirect_uri()),
                ("client_id", client_id),
                ("client_secret", client_secret),
                ("code_verifier", code_verifier),
            ])
            .send_traced()
            .await?;
        let status = token_resp.status();
        let raw = token_resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(O2Error::Auth(format!(
                "Token exchange failed (status {}): {}",
                status,
                truncate_utf8(&raw, 300)
            )));
        }
        let token: OidcToken = serde_json::from_str(&raw).map_err(|e| {
            O2Error::Auth(format!(
                "Failed to parse token response: {} — body: {}",
                e,
                truncate_utf8(&raw, 300)
            ))
        })?;

        // 2. Wrap the token the way the app does and open a SAPI session.
        //    The server answers with a 302 whose cookies carry the
        //    session; the wrapper is stored as the renewal token so the
        //    session can later renew itself without a new SMS.
        let wrapper = token.sapi_wrapper();
        let session = self
            .sapi_oauth_session(&format!("oauth {}", wrapper), None)
            .await?;
        Ok(LoginResponse {
            // Store the server's enriched token (returned in the 200 body),
            // which is the one renewals must present; fall back to the
            // wrapper only if the response carried none.
            access_token: session.access_token.unwrap_or(wrapper),
            jsessionid: session.jsessionid,
            validationkey: session.validationkey,
            encryption_token: session.encryption_token.unwrap_or_default(),
        })
    }

    /// Open or renew a SAPI session with an `oauth <wrapper>` token by
    /// posting to `/sapi/login/oauth?action=login`. Both the first native
    /// login and the silent renewal use this; the server replies with a
    /// 302 whose `Set-Cookie` carries the new `JSESSIONID` and
    /// `validationKey`, which are returned as `(jsessionid, validationkey)`.
    ///
    /// The non-redirecting client is used on purpose: the default client
    /// would follow the 302 to the web SPA and mask the session as a
    /// `200 text/html` (the `index.html` response).
    async fn sapi_oauth_session(
        &self,
        auth_header: &str,
        existing: Option<(&str, &str)>,
    ) -> Result<SapiSession, O2Error> {
        let url = format!("{}/sapi/login/oauth", base_url());
        // The renewal carries the existing `validationkey` (CSRF guard);
        // the first login has none yet.
        let mut query = vec![("action", "login"), ("responsetime", "true")];
        if let Some((_, vk)) = existing {
            query.push(("validationkey", vk));
        }
        // First login has no session yet, so bootstrap an anonymous
        // `JSESSIONID`. Renewal instead replays the stored (now-expired)
        // cookie, exactly as the app does: the server pairs that cookie
        // with the `validationkey` and the token and issues a fresh
        // session. A new anonymous cookie would not match the stored
        // `validationkey` and the server answers 401.
        if existing.is_none() {
            self.init_session().await?;
        }
        let mut builder = self
            .no_redirect
            .post(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&query)
            .header(header::USER_AGENT, APP_USER_AGENT)
            .header("authorization", auth_header)
            .header("x-deviceid", &self.device_id)
            .header("x-devicename", "")
            .header("x-request-id", random_nonce());
        if let Some((jsessionid, _)) = existing {
            builder = builder.header("cookie", format!("JSESSIONID={}", jsessionid));
        }
        let resp = builder.send_traced().await?;

        let status = resp.status();
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let location = resp
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let set_cookie_names: Vec<String> = resp
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .map(|c| c.split('=').next().unwrap_or("").trim().to_string())
            .collect();
        let cookie_jsessionid = set_cookie_value(resp.headers(), "JSESSIONID");
        let cookie_validationkey = set_cookie_value(resp.headers(), "validationKey");
        let raw_body = resp.text().await.unwrap_or_default();

        // Two response shapes carry the new session:
        //  - first login: a 302 with `JSESSIONID` + `validationKey` in
        //    `Set-Cookie` (no body);
        //  - renewal: a 200 with a JSON body `{"data":{...}}` holding the
        //    new `jsessionid` / `validationkey` (and a fresh token), plus
        //    `JSESSIONID` in `Set-Cookie`.
        let body: Option<serde_json::Value> = serde_json::from_str(&raw_body).ok();
        let data = body.as_ref().and_then(|b| b.get("data"));
        let field = |name: &str| {
            data.and_then(|d| d.get(name))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let jsessionid = field("jsessionid").or(cookie_jsessionid);
        let validationkey = field("validationkey").or(cookie_validationkey);
        if let (Some(jsessionid), Some(validationkey)) = (jsessionid, validationkey) {
            if !jsessionid.is_empty() && !validationkey.is_empty() {
                return Ok(SapiSession {
                    jsessionid,
                    validationkey,
                    access_token: field("access_token"),
                    encryption_token: field("encryption-token"),
                });
            }
        }
        Err(no_session_error(
            status.as_u16(),
            &content_type,
            &location,
            &set_cookie_names,
            &raw_body,
        ))
    }

    /// The account's phone number as 9 national digits, from the profile.
    ///
    /// `GET /sapi/profile?action=get`
    pub async fn get_profile_msisdn(&self, auth: &AuthConfig) -> Result<Option<String>, O2Error> {
        let url = format!("{}/sapi/profile", base_url());
        let req = self
            .client
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("action", "get"), ("validationkey", &auth.validationkey)]);
        let resp = self.send_sapi(req, auth).await?;
        let raw_body = resp.text().await?;
        let value: serde_json::Value = serde_json::from_str(&raw_body)
            .map_err(|e| O2Error::Parse(format!("Failed to parse profile: {}", e)))?;
        Ok(value["data"]["user"]["phones"]
            .as_array()
            .and_then(|phones| phones.iter().find_map(|p| p["phonenumber"].as_str()))
            .map(|n| n.strip_prefix("34").unwrap_or(n).to_string()))
    }

    // ------------------------------------------------------------------
    // Folder / Media Listing
    // ------------------------------------------------------------------

    /// Get ALL folders in the account.  Returns a flat list; callers
    /// should build the tree by resolving `parentid` links.
    ///
    /// `POST /sapi/media/folder?action=get`
    pub async fn get_all_folders(&self, auth: &AuthConfig) -> Result<Vec<FolderEntry>, O2Error> {
        let prefetched = self
            .prefetched_folders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(folders) = prefetched {
            return Ok(folders);
        }
        let (status, raw) = self.request_folders(auth).await?;
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(O2Error::SessionExpired);
        }
        parse_folders(status, &raw)
    }

    /// `get_all_folders` as the server has it now, never the list fetched
    /// when the session was checked (a command that changes folders, or
    /// that waited on a question, needs the current one).
    pub async fn get_all_folders_now(
        &self,
        auth: &AuthConfig,
    ) -> Result<Vec<FolderEntry>, O2Error> {
        self.prefetched_folders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.get_all_folders(auth).await
    }

    /// Check the stored session like `is_session_valid`, by asking for the
    /// folder list, which nearly every command asks for anyway: the next
    /// `get_all_folders` call gets it without a request of its own.
    pub async fn check_session(&self, auth: &AuthConfig) -> Result<bool, O2Error> {
        let (status, raw) = self.request_folders(auth).await?;
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Ok(false);
        }
        if let Ok(folders) = parse_folders(status, &raw) {
            *self
                .prefetched_folders
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(folders);
        }
        Ok(true)
    }

    /// `POST /sapi/media/folder?action=get`: status and body.
    async fn request_folders(
        &self,
        auth: &AuthConfig,
    ) -> Result<(reqwest::StatusCode, String), O2Error> {
        let url = format!("{}/sapi/media/folder", base_url());
        // A short outage can also answer 200 with `FOL-1000` ("Unknown
        // exception in folder handling"): tried again like a 500.
        let mut retry = 0;
        loop {
            let req = self
                .client
                .post(&url)
                .timeout(REQUEST_TIMEOUT)
                .query(&[("action", "get"), ("validationkey", &auth.validationkey)]);
            let resp = self.send_sapi_any_status(req, auth).await?;
            let status = resp.status();
            let raw = resp.text().await?;
            let outage = status.is_success() && sapi_error(&raw).is_some_and(|e| e.is("FOL-1000"));
            if !outage || retry >= READ_RETRIES {
                return Ok((status, raw));
            }
            let fields = crate::events::retry_fields(
                "outage",
                retry + 1,
                Some(Duration::from_secs(1 << retry)),
                Some(status.as_u16()),
                Some("FOL-1000"),
            );
            crate::events::emit("retry", fields.clone());
            crate::log::info(
                "retry",
                "folder list: FOL-1000 (outage); trying again",
                fields,
            );
            tokio::time::sleep(crate::testing::wait(Duration::from_secs(1 << retry))).await;
            retry += 1;
        }
    }

    /// Every file in the account. Listing them all takes one request per
    /// 1,000 files, so the list is kept in a local cache (see `cache`) and
    /// only what changed since is asked for; the whole account is listed
    /// when there is no usable cache, or anything about updating it goes
    /// wrong. Download URLs aren't cached: files from the cache have none.
    ///
    /// `POST /sapi/media?action=get` with JSON body specifying fields.
    pub async fn get_all_media(&self, auth: &AuthConfig) -> Result<Vec<MediaItem>, O2Error> {
        // The cache is per account; without a phone number to tell
        // accounts apart, don't use one.
        let account = auth.msisdn.as_str();
        if !crate::cache::enabled() || account.is_empty() {
            return Ok(in_listing_order(self.list_media(None, auth).await?));
        }
        // The state as it is now (another run may have updated the cache),
        // and once more if another run wrote a new list meanwhile.
        let mut tries = 0;
        while let Some(cache) = crate::cache::load_fresh(account) {
            tries += 1;
            match self.update_cache(cache, auth).await {
                Ok(Some(media)) => return Ok(media),
                Ok(None) if tries < 2 => continue,
                Ok(None) => {
                    crate::log::info(
                        "cache",
                        "list out of step; listing everything",
                        serde_json::json!({}),
                    );
                    break;
                }
                Err(e) => {
                    if tracing() {
                        eprintln!("[trace] cache not updated ({e}); listing everything");
                    }
                    crate::log::info(
                        "cache",
                        "not updated; listing everything",
                        serde_json::json!({ "error": e.to_string() }),
                    );
                    break;
                }
            }
        }
        // The cursor is taken before listing, so changes made meanwhile
        // are applied again next time rather than missed.
        let cursor = self.changes_since(FAR_FUTURE_MS, auth).await.ok();
        // What this CLI uploaded moments ago, which this listing may not
        // have yet: still waited for, and listed as sent, as before.
        let before = crate::cache::load(account);
        let media = in_listing_order(self.list_media(None, auth).await?);
        if let Some(changes) = cursor {
            let mut cache = crate::cache::MediaCache::new(account, changes.requesttime);
            if let Some(before) = &before {
                crate::cache::carry_pending(before, &mut cache, &media, crate::config::now_unix());
            }
            crate::cache::save(&mut cache, &media);
            return Ok(crate::cache::with_provisional(&cache, media));
        }
        Ok(media)
    }

    /// The server's time now, as the change log counts it (Unix ms): where
    /// `changed_since` can start later.
    pub async fn change_cursor(&self, auth: &AuthConfig) -> Result<u64, O2Error> {
        Ok(self.changes_since(FAR_FUTURE_MS, auth).await?.requesttime)
    }

    /// The files added, changed, moved or renamed since `cursor` (from
    /// `change_cursor`), and whether the log
    /// also had something it couldn't tell is not a file. The change log
    /// knows of a new upload at once, while listings take up to a minute.
    /// With `overlap`, from a minute before `cursor`: a change made just
    /// before it can take a few seconds to show up in the log.
    pub async fn changed_since(
        &self,
        cursor: u64,
        overlap: bool,
        auth: &AuthConfig,
    ) -> Result<(Vec<u64>, bool), O2Error> {
        let from = if overlap {
            cursor.saturating_sub(CHANGES_OVERLAP_MS)
        } else {
            cursor
        };
        let changes = self.changes_since(from, auth).await?;
        Ok((changes.changed, changes.unknown.is_some()))
    }

    /// The files deleted since `from` (Unix ms, server time). The change
    /// log knows of a deletion at once, while listings take a while.
    pub async fn deleted_since(&self, from: u64, auth: &AuthConfig) -> Result<Vec<u64>, O2Error> {
        Ok(self.changes_since(from, auth).await?.deleted)
    }

    /// Every file, listed from the server now, without the local cache:
    /// for decisions that delete (`upload-dir --delete`), which mustn't
    /// rest on a change log that might have missed something.
    pub async fn get_all_media_uncached(
        &self,
        auth: &AuthConfig,
    ) -> Result<Vec<MediaItem>, O2Error> {
        Ok(in_listing_order(self.list_media(None, auth).await?))
    }

    /// `get_all_media`, after waiting (up to `max_wait`) for the files the
    /// cache knows of but the server doesn't return yet, such as uploads
    /// of the last minute, so they aren't taken for missing. Also returns
    /// how many are still missing.
    pub async fn get_all_media_settled(
        &self,
        auth: &AuthConfig,
        max_wait: Duration,
    ) -> Result<(Vec<MediaItem>, usize), O2Error> {
        let start = std::time::Instant::now();
        let mut said = false;
        loop {
            let media = self.get_all_media(auth).await?;
            let pending = crate::cache::pending_count(&auth.msisdn);
            if pending == 0 || start.elapsed() >= crate::testing::wait(max_wait) {
                return Ok((media, pending));
            }
            if !said {
                crate::info!(
                    "→ Waiting for {} file(s) uploaded moments ago to show up in the listing…",
                    pending
                );
                said = true;
            }
            tokio::time::sleep(crate::testing::wait(Duration::from_secs(5))).await;
        }
    }

    /// Apply the change log since `cache.cursor` to the cache, save it if
    /// that changed anything, and return its files, in listing order;
    /// `None` if the list isn't the one that goes with `cache` (another
    /// run saved one meanwhile).
    async fn update_cache(
        &self,
        mut cache: crate::cache::MediaCache,
        auth: &AuthConfig,
    ) -> Result<Option<Vec<MediaItem>>, O2Error> {
        let changes = self
            .changes_since(cache.cursor.saturating_sub(CHANGES_OVERLAP_MS), auth)
            .await?;
        if let Some(kind) = changes.unknown {
            return Err(O2Error::api(format!("unknown kind of change '{kind}'")));
        }
        let now = crate::config::now_unix();
        let deleted: std::collections::HashSet<u64> = changes.deleted.iter().copied().collect();
        // Changed files, plus those still pending from last time.
        let mut wanted: Vec<u64> = changes.changed.clone();
        let mut since: std::collections::HashMap<u64, u64> = Default::default();
        for &(id, first) in &cache.pending {
            wanted.push(id);
            since.insert(id, first);
        }
        wanted.retain(|id| !deleted.contains(id));
        wanted.sort_unstable();
        wanted.dedup();

        let mut fresh: std::collections::HashMap<u64, MediaItem> = Default::default();
        for batch in wanted.chunks(MEDIA_PAGE_SIZE) {
            // A file still being validated (MED-1017) is just still
            // pending: no waiting for it here.
            match self.media_by_ids(batch, auth, false).await {
                Ok(items) => {
                    for mut item in items {
                        // Download URLs expire: not kept.
                        item.url = None;
                        fresh.insert(item.id, item);
                    }
                }
                Err(e) if is_validating(&e) => {}
                Err(e) => return Err(e),
            }
        }
        // The list, only now that the change log was read.
        let Some(mut media) = crate::cache::load_media(&cache) else {
            return Ok(None);
        };
        // Drop deleted files and the old version of changed ones; those
        // the server didn't return stay out until it does.
        let wanted_set: std::collections::HashSet<u64> = wanted.iter().copied().collect();
        let mut removed: std::collections::HashMap<u64, MediaItem> = Default::default();
        media.retain(|m| {
            let drop = deleted.contains(&m.id) || wanted_set.contains(&m.id);
            if drop {
                removed.insert(m.id, m.clone());
            }
            !drop
        });
        let pending: Vec<(u64, u64)> = wanted
            .iter()
            .filter(|id| !fresh.contains_key(id))
            .map(|&id| (id, since.get(&id).copied().unwrap_or(now)))
            .collect();
        // Something the server still doesn't return, long after, would
        // stay out of the cache for good: list everything instead.
        if let Some((id, _)) = pending
            .iter()
            .find(|(_, first)| now.saturating_sub(*first) >= PENDING_FOR_SECS)
        {
            return Err(O2Error::api(format!("file {id} still not returned")));
        }
        // Whether the list changed: a file in it gone, or back different.
        let mut list_changed = false;
        let mut back = Vec::new();
        for id in &wanted {
            if let Some(item) = fresh.remove(id) {
                list_changed |= removed.remove(id).as_ref() != Some(&item);
                back.push(item);
            }
        }
        crate::cache::insert_sorted(&mut media, back);
        list_changed |= !removed.is_empty();
        // What this CLI uploaded stays listed as sent until the server
        // returns it (or gives up on it, and everything is listed again).
        let still: std::collections::HashSet<u64> = pending.iter().map(|(id, _)| *id).collect();
        let provisional: Vec<crate::cache::CachedItem> = cache
            .provisional
            .iter()
            .filter(|p| still.contains(&p.id))
            .cloned()
            .collect();
        // The log reported something (even if nothing came out
        // different): the cursor moves on, so it isn't asked for again
        // and again. Nothing at all: nothing written.
        let reported = !changes.changed.is_empty() || !changes.deleted.is_empty();
        let state_changed =
            reported || pending != cache.pending || provisional != cache.provisional;
        cache.pending = pending;
        cache.provisional = provisional;
        if state_changed {
            cache.cursor = changes.requesttime;
        }
        if list_changed {
            crate::cache::save(&mut cache, &media);
        } else if state_changed {
            crate::cache::save_state(&cache);
        }
        crate::log::info(
            "cache",
            "updated",
            serde_json::json!({
                "files": media.len(), "changed": wanted.len(),
                "deleted": deleted.len(), "pending": cache.pending.len(),
                "saved": list_changed || state_changed,
            }),
        );
        if tracing() {
            eprintln!(
                "[trace] cache: {} files, {} changed, {} deleted, {} pending{}",
                media.len(),
                wanted.len(),
                deleted.len(),
                cache.pending.len(),
                if list_changed {
                    ", list saved"
                } else if state_changed {
                    ", state saved"
                } else {
                    ""
                }
            );
        }
        Ok(Some(crate::cache::with_provisional(&cache, media)))
    }

    /// What changed in the account since `from` (Unix ms, server time):
    /// the IDs of files added, changed, moved or renamed, and of files
    /// deleted. Each file appears once, with its latest change.
    ///
    /// `GET /sapi/profile/changes?action=get&from=<ms>&origin=omh,dropbox`
    async fn changes_since(&self, from: u64, auth: &AuthConfig) -> Result<Changes, O2Error> {
        let url = format!("{}/sapi/profile/changes", base_url());
        let req = self.client.get(&url).timeout(REQUEST_TIMEOUT).query(&[
            ("action", "get"),
            ("from", &from.to_string()),
            ("origin", "omh,dropbox"),
            ("validationkey", &auth.validationkey),
        ]);
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw = resp.text().await?;
        if !status.is_success() {
            return Err(status_error(
                status,
                &raw,
                format!(
                    "Get changes failed (status {}): {}",
                    status,
                    truncate_utf8(&raw, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw) {
            return Err(O2Error::api_sapi(
                &err,
                format!("Get changes failed: {}", err),
            ));
        }
        parse_changes(&raw)
    }

    /// Whether the change log reports file `id` deleted since `from`
    /// (Unix ms).
    pub async fn was_deleted_since(
        &self,
        id: u64,
        from: u64,
        auth: &AuthConfig,
    ) -> Result<bool, O2Error> {
        Ok(self.changes_since(from, auth).await?.deleted.contains(&id))
    }

    /// The files directly in folder `folder_id` (not in its subfolders),
    /// without listing the whole account. Photos and videos the phone app
    /// uploads have no folder (`ls` shows them in the root) and are never
    /// returned here, not even for the root folder.
    ///
    /// `POST /sapi/media?action=get&folderid=<id>`
    pub async fn get_folder_media(
        &self,
        folder_id: u64,
        auth: &AuthConfig,
    ) -> Result<Vec<MediaItem>, O2Error> {
        self.list_media(Some(folder_id), auth).await
    }

    /// Every file, or with `folder` the files in that folder, a page of
    /// 1000 at a time.
    async fn list_media(
        &self,
        folder: Option<u64>,
        auth: &AuthConfig,
    ) -> Result<Vec<MediaItem>, O2Error> {
        // The first page alone (a folder's files usually fit in it), then
        // `MEDIA_PAGES_AT_ONCE` pages at a time until one comes back short.
        let mut all = self.media_page(folder, 0, auth).await?;
        let mut step = MEDIA_PAGE_SIZE;
        let mut full = all.len() == MEDIA_PAGE_SIZE;
        let mut offset = all.len();
        // A short first page of a round size may be the server's own page
        // size, lower than asked (another service's): what comes after it
        // says. If more, its pages are that size.
        if may_be_capped(all.len(), MEDIA_PAGE_SIZE) {
            let more = self.media_page(folder, all.len(), auth).await?;
            if !more.is_empty() {
                step = all.len();
                full = more.len() >= step;
                offset += more.len();
                all.extend(more);
            }
        }
        while full {
            let pages = futures_util::future::try_join_all(
                (0..MEDIA_PAGES_AT_ONCE).map(|i| self.media_page(folder, offset + i * step, auth)),
            )
            .await?;
            for page in pages {
                if !full {
                    break;
                }
                full = page.len() >= step;
                offset += page.len();
                all.extend(page);
            }
        }
        // A file that moved between pages while they were read: once.
        let mut seen = std::collections::HashSet::new();
        all.retain(|m| seen.insert(m.id));
        Ok(all)
    }

    /// One page of `list_media`: up to `MEDIA_PAGE_SIZE` files from `offset`.
    async fn media_page(
        &self,
        folder: Option<u64>,
        offset: usize,
        auth: &AuthConfig,
    ) -> Result<Vec<MediaItem>, O2Error> {
        #[derive(Deserialize)]
        struct MediaData {
            media: Vec<MediaItem>,
        }

        let url = format!("{}/sapi/media", base_url());
        let payload = serde_json::json!({
            "data": {
                "fields": ["name", "size", "folderid", "url", "creationdate", "modificationdate",
                           "uploaded"]
            }
        });
        let mut query = vec![
            ("action", "get".to_string()),
            ("validationkey", auth.validationkey.clone()),
            ("limit", MEDIA_PAGE_SIZE.to_string()),
            ("offset", offset.to_string()),
        ];
        if let Some(id) = folder {
            query.push(("folderid", id.to_string()));
        }
        let req = self
            .client
            .post(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&query)
            .header("content-type", "application/json")
            .json(&payload);

        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw_body = resp.text().await?;

        if !status.is_success() {
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "Get media failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            ));
        }

        let body: RawResponse<MediaData> = serde_json::from_str(&raw_body).map_err(|e| {
            O2Error::Parse(format!(
                "Failed to parse media list: {} — body: {}",
                e,
                truncate_utf8(&raw_body, 300)
            ))
        })?;
        Ok(body.data.media)
    }

    /// One file, asked for by ID, or `None` if there is no such file. It
    /// sees a new upload a few seconds after it, sooner than the full
    /// listing (`get_all_media`), which can take up to a minute.
    ///
    /// `POST /sapi/media?action=get&origin=omh,dropbox` with
    /// `{"data":{"ids":[<id>],"fields":[...]}}`
    pub async fn get_media_by_id(
        &self,
        media_id: u64,
        auth: &AuthConfig,
    ) -> Result<Option<MediaItem>, O2Error> {
        let media = self.get_media_by_ids(&[media_id], auth).await?;
        Ok(media.into_iter().find(|m| m.id == media_id))
    }

    /// The files with these IDs that exist, in one request (the server
    /// answers 2,000 at once in a fraction of a second; callers send at
    /// most `MEDIA_PAGE_SIZE`). IDs that don't exist are left out.
    pub async fn get_media_by_ids(
        &self,
        media_ids: &[u64],
        auth: &AuthConfig,
    ) -> Result<Vec<MediaItem>, O2Error> {
        self.media_by_ids(media_ids, auth, true).await
    }

    /// `get_media_by_ids`; with `retry`, a file still being validated
    /// (MED-1017) is waited for.
    async fn media_by_ids(
        &self,
        media_ids: &[u64],
        auth: &AuthConfig,
        retry: bool,
    ) -> Result<Vec<MediaItem>, O2Error> {
        #[derive(Deserialize)]
        struct MediaData {
            #[serde(default)]
            media: Vec<MediaItem>,
        }
        let ids: Vec<String> = media_ids.iter().map(|id| id.to_string()).collect();
        let body = serde_json::json!({
            "data": {
                "ids": ids,
                "fields": ["name", "size", "folderid", "url", "creationdate", "modificationdate",
                           "uploaded"]
            }
        });
        let request = || async {
            let url = format!("{}/sapi/media", base_url());
            let req = self
                .client
                .post(&url)
                .timeout(REQUEST_TIMEOUT)
                .query(&[
                    ("action", "get"),
                    ("origin", "omh,dropbox"),
                    ("validationkey", &auth.validationkey),
                ])
                .json(&body);
            let resp = self.send_sapi(req, auth).await?;
            let status = resp.status();
            let raw = resp.text().await?;
            if !status.is_success() {
                return Err(status_error(
                    status,
                    &raw,
                    format!(
                        "Get media failed (status {}): {}",
                        status,
                        truncate_utf8(&raw, 300)
                    ),
                ));
            }
            if let Some(err) = sapi_error(&raw) {
                return Err(O2Error::api_sapi(
                    &err,
                    format!("Get media failed: {}", err),
                ));
            }
            Ok(raw)
        };
        let raw = if retry {
            retry_while_validating(request).await?
        } else {
            request().await?
        };
        let data: RawResponse<MediaData> = parse_json(&raw, "media")?;
        Ok(data.data.media)
    }

    /// `get_media_by_ids`, with each file's `MediaDetails` (EXIF data and
    /// thumbnails) too.
    pub async fn get_media_details_by_ids(
        &self,
        media_ids: &[u64],
        auth: &AuthConfig,
    ) -> Result<Vec<(MediaItem, MediaDetails)>, O2Error> {
        self.media_details_by_ids(media_ids, auth, true).await
    }

    /// `get_media_details_by_ids` without waiting for a file still being
    /// validated (MED-1017): an error at once instead, for callers that
    /// would rather ask again later (`thumbnails`).
    pub async fn get_media_details_by_ids_now(
        &self,
        media_ids: &[u64],
        auth: &AuthConfig,
    ) -> Result<Vec<(MediaItem, MediaDetails)>, O2Error> {
        self.media_details_by_ids(media_ids, auth, false).await
    }

    async fn media_details_by_ids(
        &self,
        media_ids: &[u64],
        auth: &AuthConfig,
        retry: bool,
    ) -> Result<Vec<(MediaItem, MediaDetails)>, O2Error> {
        let ids: Vec<String> = media_ids.iter().map(|id| id.to_string()).collect();
        // `mediatype` comes without asking (asking for it is rejected).
        let body = serde_json::json!({
            "data": {
                "ids": ids,
                "fields": ["name", "size", "folderid", "url", "creationdate",
                           "modificationdate", "uploaded", "exif", "thumbnails"]
            }
        });
        let request = || async {
            let url = format!("{}/sapi/media", base_url());
            let req = self
                .client
                .post(&url)
                .timeout(REQUEST_TIMEOUT)
                .query(&[
                    ("action", "get"),
                    ("origin", "omh,dropbox"),
                    ("validationkey", &auth.validationkey),
                ])
                .json(&body);
            let resp = self.send_sapi(req, auth).await?;
            let status = resp.status();
            let raw = resp.text().await?;
            if !status.is_success() {
                return Err(status_error(
                    status,
                    &raw,
                    format!(
                        "Get media failed (status {}): {}",
                        status,
                        truncate_utf8(&raw, 300)
                    ),
                ));
            }
            if let Some(err) = sapi_error(&raw) {
                return Err(O2Error::api_sapi(
                    &err,
                    format!("Get media failed: {}", err),
                ));
            }
            Ok(raw)
        };
        let raw = if retry {
            retry_while_validating(request).await?
        } else {
            request().await?
        };
        let data: RawResponse<serde_json::Value> = parse_json(&raw, "media")?;
        detailed_items(data.data.get("media"))
    }

    /// Every file O2 files under `kind` (`audio`, `file`, `picture` or
    /// `video`): what its website shows as Música, Documentos… Paged
    /// `GET /sapi/media/<kind>?action=get`. O2 leaves out the folder of
    /// some kinds: `ops::media` takes it from the full listing.
    pub async fn get_media_of_kind(
        &self,
        kind: &str,
        auth: &AuthConfig,
    ) -> Result<Vec<(MediaItem, MediaDetails)>, O2Error> {
        const PAGE: usize = 500;
        let key = match kind {
            "audio" => "audios",
            "file" => "files",
            "picture" => "pictures",
            "video" => "videos",
            other => return Err(O2Error::Invalid(format!("unknown media kind '{}'", other))),
        };
        let mut all: Vec<(MediaItem, MediaDetails)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        // At most 2,000 pages (a million files): a server that ignored the
        // offset would otherwise be asked forever.
        for _ in 0..2000 {
            let url = format!("{}/sapi/media/{}", base_url(), kind);
            let offset = all.len().to_string();
            let req = self.client.get(&url).timeout(REQUEST_TIMEOUT).query(&[
                ("action", "get"),
                ("limit", &PAGE.to_string()),
                ("offset", offset.as_str()),
                ("validationkey", &auth.validationkey),
            ]);
            let resp = self.send_sapi(req, auth).await?;
            let status = resp.status();
            let raw = resp.text().await?;
            if !status.is_success() {
                return Err(status_error(
                    status,
                    &raw,
                    format!(
                        "Get {} failed (status {}): {}",
                        key,
                        status,
                        truncate_utf8(&raw, 300)
                    ),
                ));
            }
            if let Some(err) = sapi_error(&raw) {
                return Err(O2Error::api_sapi(
                    &err,
                    format!("Get {} failed: {}", key, err),
                ));
            }
            let data: RawResponse<serde_json::Value> = parse_json(&raw, key)?;
            let Some(list) = data.data.get(key) else {
                return Err(O2Error::Parse(format!("no '{}' in the response", key)));
            };
            let page = detailed_items(Some(list))?;
            let got = page.len();
            // Files moving between pages while listing: each once.
            let new: Vec<_> = page
                .into_iter()
                .filter(|(m, _)| seen.insert(m.id))
                .collect();
            let stalled = new.is_empty();
            all.extend(new);
            if got == 0 || stalled || (got < PAGE && !may_be_capped(got, PAGE)) {
                return Ok(all);
            }
        }
        Ok(all)
    }

    /// The account's labels of these `origins` (see `Label`): albums,
    /// and those O2 Cloud makes by itself (places, people, moments).
    /// `POST /sapi/label?action=get`, 100 a page, as the web client asks.
    pub async fn get_labels(
        &self,
        origins: &[&str],
        auth: &AuthConfig,
    ) -> Result<Vec<Label>, O2Error> {
        #[derive(Deserialize)]
        struct LabelData {
            #[serde(default)]
            labels: Vec<Label>,
            #[serde(default)]
            more: bool,
        }
        let body = serde_json::json!({
            "data": { "types": ["picture", "video"], "origin": origins }
        });
        let mut labels = Vec::new();
        // Fewer in a test run, to try the cap.
        let max_pages = if crate::testing::active() {
            50
        } else {
            MAX_LABEL_PAGES
        };
        for _ in 0..max_pages {
            let url = format!("{}/sapi/label", base_url());
            let offset = labels.len().to_string();
            let req = self
                .client
                .post(&url)
                .timeout(REQUEST_TIMEOUT)
                .query(&[
                    ("action", "get"),
                    ("limit", "100"),
                    ("shared_items", "true"),
                    ("offset", offset.as_str()),
                    ("validationkey", &auth.validationkey),
                ])
                .json(&body);
            let resp = self.send_sapi(req, auth).await?;
            let status = resp.status();
            let raw = resp.text().await?;
            if !status.is_success() {
                return Err(status_error(
                    status,
                    &raw,
                    format!(
                        "Get labels failed (status {}): {}",
                        status,
                        truncate_utf8(&raw, 300)
                    ),
                ));
            }
            if let Some(err) = sapi_error(&raw) {
                return Err(O2Error::api_sapi(
                    &err,
                    format!("Get labels failed: {}", err),
                ));
            }
            let page: RawResponse<LabelData> = parse_json(&raw, "labels")?;
            let got = page.data.labels.len();
            labels.extend(page.data.labels);
            if !page.data.more || got == 0 {
                return Ok(labels);
            }
        }
        Err(O2Error::api(format!(
            "Get labels: still more after {} pages of 100; stopped (the server keeps \
             saying there is more)",
            max_pages
        )))
    }

    /// Change a label as O2 Cloud's website does: `POST
    /// /sapi/label?action=<action>` with `{"data": data}`, its answer's
    /// `data`. `save` renames (`{labelid, name}`), `merge` joins people
    /// (`{labelids, to}`), `unmerge` takes photos out to a person of their
    /// own (`{itemids, from}`, refused with LAB-1021: not used), `remove-item` takes them out
    /// (`{items, labelid}`), `set-cover` picks the cover (`{labelid,
    /// coverid}`).
    pub async fn label_action(
        &self,
        action: &str,
        data: serde_json::Value,
        auth: &AuthConfig,
    ) -> Result<serde_json::Value, O2Error> {
        let body = serde_json::json!({ "data": data });
        let what = format!("Label {action}");
        let raw = self
            .sapi_post_json("/sapi/label", action, &body, auth, &what)
            .await?;
        Ok(serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .map(|v| v["data"].clone())
            .unwrap_or(serde_json::Value::Null))
    }

    /// The account's features and their status, as O2 Cloud's website asks
    /// for them: `GET /sapi/features`. A status is `active`,
    /// `activatable` (off, and it can be turned on), `activating` or
    /// `notactivatable` (the service doesn't offer it to this account).
    pub async fn features(&self, auth: &AuthConfig) -> Result<Vec<Feature>, O2Error> {
        let url = format!("{}/sapi/features", base_url());
        let req = self
            .client
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("validationkey", &auth.validationkey)]);
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw_body = resp.text().await?;
        if !status.is_success() {
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "Get features failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw_body) {
            return Err(O2Error::api_sapi(
                &err,
                format!("Get features failed: {}", err),
            ));
        }
        #[derive(Deserialize)]
        struct Features {
            #[serde(default)]
            features: Vec<Feature>,
        }
        let body: RawResponse<Features> = serde_json::from_str(&raw_body).map_err(|e| {
            O2Error::Parse(format!(
                "Failed to parse features: {} — body: {}",
                e,
                truncate_utf8(&raw_body, 300)
            ))
        })?;
        Ok(body.data.features)
    }

    /// Turn a feature on or off, as the website does: `POST
    /// /sapi/features/<name>?action=activate|deactivate`, with no body.
    pub async fn set_feature(
        &self,
        name: &str,
        on: bool,
        auth: &AuthConfig,
    ) -> Result<(), O2Error> {
        let action = if on { "activate" } else { "deactivate" };
        let url = format!("{}/sapi/features/{}", base_url(), name);
        let req = self
            .client
            .post(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("action", action), ("validationkey", &auth.validationkey)]);
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw_body = resp.text().await?;
        let what = format!("Turning {} {}", name, if on { "on" } else { "off" });
        if !status.is_success() {
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "{} failed (status {}): {}",
                    what,
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw_body) {
            return Err(O2Error::api_sapi(&err, format!("{} failed: {}", what, err)));
        }
        Ok(())
    }

    /// Save a property of the profile, as the website does: `POST
    /// /sapi/profile/properties?action=set` with `{"data":{"properties":
    /// [{name, value}]}}`.
    pub async fn set_profile_property(
        &self,
        name: &str,
        value: serde_json::Value,
        auth: &AuthConfig,
    ) -> Result<(), O2Error> {
        let body =
            serde_json::json!({ "data": { "properties": [{ "name": name, "value": value }] } });
        self.sapi_post_json(
            "/sapi/profile/properties",
            "set",
            &body,
            auth,
            "Saving a profile property",
        )
        .await
        .map(|_| ())
    }

    /// The download URL of one file, asked for by ID. A file uploaded a
    /// moment ago can be listed without a `url` until SAPI has validated
    /// it; this asks again until it has one.
    pub async fn media_download_url(
        &self,
        media_id: u64,
        auth: &AuthConfig,
    ) -> Result<String, O2Error> {
        let mut attempt = 0;
        loop {
            let url = self
                .get_media_by_id(media_id, auth)
                .await?
                .and_then(|m| m.url);
            match url {
                Some(url) => return Ok(url),
                None if attempt < VALIDATION_RETRIES => {
                    attempt += 1;
                    tokio::time::sleep(crate::testing::wait(VALIDATION_RETRY_DELAY)).await;
                }
                None => {
                    return Err(O2Error::NotFound(format!(
                        "Media {} has no download URL yet (the server may still be \
                         processing it; try again in a moment)",
                        media_id
                    )))
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Folder Management
    // ------------------------------------------------------------------

    /// Create a new folder.
    ///
    /// `POST /sapi/media/folder?action=save`
    pub async fn create_folder(
        &self,
        name: &str,
        parent_id: u64,
        auth: &AuthConfig,
    ) -> Result<u64, O2Error> {
        if let Some(problem) = folder_name_problem(name) {
            return Err(O2Error::Invalid(format!(
                "can't create folder: {}",
                problem
            )));
        }
        let url = format!("{}/sapi/media/folder", base_url());
        let now = crate::util::system_time_to_compact_iso(std::time::SystemTime::now());

        #[derive(Serialize)]
        struct FolderCreateRequest {
            data: FolderCreateData,
        }
        #[derive(Serialize)]
        struct FolderCreateData {
            creationdate: String,
            magic: bool,
            modificationdate: String,
            name: String,
            parentid: u64,
        }

        let payload = FolderCreateRequest {
            data: FolderCreateData {
                creationdate: now.clone(),
                magic: false,
                modificationdate: now,
                name: name.to_string(),
                parentid: parent_id,
            },
        };

        let req = self
            .client
            .post(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("action", "save"), ("validationkey", &auth.validationkey)])
            .json(&payload);

        let resp = self.send_sapi(req, auth).await?;

        let status = resp.status();
        let raw_body = resp.text().await?;

        if !status.is_success() {
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "Create folder failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw_body) {
            return Err(O2Error::api_sapi(
                &err,
                format!("Create folder failed: {}{}", err, limit_hint(&err)),
            ));
        }

        // A number or a string of one, as other answers give IDs: a
        // string taken for a failure would be retried, and make the
        // folder twice.
        #[derive(Deserialize)]
        struct FolderCreateResponse {
            #[serde(deserialize_with = "deserialize_id")]
            id: u64,
        }

        let body: FolderCreateResponse = serde_json::from_str(&raw_body).map_err(|e| {
            O2Error::Parse(format!(
                "Failed to parse create folder response: {} — body: {}",
                e,
                truncate_utf8(&raw_body, 200)
            ))
        })?;

        Ok(body.id)
    }

    // ------------------------------------------------------------------
    // Delete
    // ------------------------------------------------------------------

    /// Rename and/or move a folder: `name` is its (new) name and
    /// `parent_id` its (new) parent. The server wants both even when only
    /// one changes, and silently allows two folders with the same name in
    /// one parent, so callers check for that first.
    ///
    /// `POST /sapi/media/folder?action=save` with `{"data":{"id","name","parentid"}}`
    pub async fn update_folder(
        &self,
        folder_id: u64,
        name: &str,
        parent_id: u64,
        auth: &AuthConfig,
    ) -> Result<(), O2Error> {
        if let Some(problem) = folder_name_problem(name) {
            return Err(O2Error::Invalid(format!(
                "can't name the folder so: {}",
                problem
            )));
        }
        let body = serde_json::json!({
            "data": { "id": folder_id, "name": name, "parentid": parent_id }
        });
        self.sapi_post_json("/sapi/media/folder", "save", &body, auth, "Update folder")
            .await?;
        Ok(())
    }

    /// Copy a file on the server into folder `parent_id`, optionally under
    /// a new name; returns the copy's media ID. On a name clash the server
    /// renames the copy (`f (1).txt`), so callers check for that first.
    ///
    /// `POST /sapi/media/file?action=copy` with `{"data":{"id","parentid","name"?}}`
    pub async fn copy_file(
        &self,
        media_id: u64,
        parent_id: u64,
        name: Option<&str>,
        auth: &AuthConfig,
    ) -> Result<u64, O2Error> {
        let mut data = serde_json::json!({ "id": media_id, "parentid": parent_id });
        if let Some(name) = name {
            data["name"] = name.into();
        }
        let body = serde_json::json!({ "data": data });
        let raw = self
            .sapi_post_json("/sapi/media/file", "copy", &body, auth, "Copy")
            .await?;

        #[derive(Deserialize)]
        struct CopyData {
            #[serde(deserialize_with = "deserialize_id")]
            id: u64,
        }
        let body: RawResponse<CopyData> = serde_json::from_str(&raw).map_err(|e| {
            O2Error::Parse(format!(
                "Failed to parse copy response: {} — body: {}",
                e,
                truncate_utf8(&raw, 200)
            ))
        })?;
        Ok(body.data.id)
    }

    /// Storage quota and usage, in bytes.
    ///
    /// `GET /sapi/media?action=get-storage-space&softdeleted=true`
    pub async fn storage_space(&self, auth: &AuthConfig) -> Result<StorageSpace, O2Error> {
        let url = format!("{}/sapi/media", base_url());
        let req = self.client.get(&url).timeout(REQUEST_TIMEOUT).query(&[
            ("action", "get-storage-space"),
            ("softdeleted", "true"),
            ("validationkey", &auth.validationkey),
        ]);
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw_body = resp.text().await?;
        if !status.is_success() {
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "Get storage space failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw_body) {
            return Err(O2Error::api_sapi(
                &err,
                format!("Get storage space failed: {}", err),
            ));
        }
        let body: RawResponse<StorageSpace> = serde_json::from_str(&raw_body).map_err(|e| {
            O2Error::Parse(format!(
                "Failed to parse storage space: {} — body: {}",
                e,
                truncate_utf8(&raw_body, 300)
            ))
        })?;
        Ok(body.data)
    }

    /// Soft-delete a folder (move to trash).
    ///
    /// `POST /sapi/media/folder?action=softdelete&id=<id>`
    pub async fn delete_folder(&self, folder_id: u64, auth: &AuthConfig) -> Result<(), O2Error> {
        retry_while_validating(|| self.delete_folder_once(folder_id, auth)).await
    }

    async fn delete_folder_once(&self, folder_id: u64, auth: &AuthConfig) -> Result<(), O2Error> {
        let url = format!("{}/sapi/media/folder", base_url());
        let req = self.client.post(&url).timeout(REQUEST_TIMEOUT).query(&[
            ("action", "softdelete"),
            ("id", &folder_id.to_string()),
            ("validationkey", &auth.validationkey),
        ]);
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(status_error(
                status,
                &body,
                format!(
                    "Delete folder failed ({}): {}",
                    status,
                    truncate_utf8(&body, 200)
                ),
            ));
        }
        // The server can refuse with a 200 and an error envelope.
        if let Some(err) = sapi_error(&body) {
            return Err(O2Error::api_sapi(
                &err,
                format!("Delete folder failed: {}", err),
            ));
        }
        Ok(())
    }

    /// Soft-delete files (move them to the trash), as the web client
    /// does: one request for a batch of IDs.
    ///
    /// `POST /sapi/media/file?action=delete&softdelete=true`
    /// with body `{"data":{"files":[<id>, ...]}}`
    pub async fn delete_files(&self, media_ids: &[u64], auth: &AuthConfig) -> Result<(), O2Error> {
        retry_while_validating(|| self.delete_files_once(media_ids, auth)).await
    }

    async fn delete_files_once(&self, media_ids: &[u64], auth: &AuthConfig) -> Result<(), O2Error> {
        let url = format!("{}/sapi/media/file", base_url());
        let payload = serde_json::json!({ "data": { "files": media_ids } });

        let req = self
            .client
            .post(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[
                ("action", "delete"),
                ("softdelete", "true"),
                ("validationkey", &auth.validationkey),
            ])
            .json(&payload);

        let resp = self.send_sapi(req, auth).await?;

        let status = resp.status();
        let raw_body = resp.text().await?;

        if !status.is_success() {
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "Delete failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw_body) {
            return Err(O2Error::api_sapi(&err, format!("Delete failed: {}", err)));
        }

        Ok(())
    }

    // ------------------------------------------------------------------
    // Trash
    // ------------------------------------------------------------------

    /// POST a trash request (`path` under `/sapi`, `action`, an optional
    /// JSON body) and return its body, or the error in it.
    async fn trash_post(
        &self,
        path: &str,
        action: &str,
        body: Option<&serde_json::Value>,
        what: &str,
        auth: &AuthConfig,
    ) -> Result<String, O2Error> {
        let url = format!("{}/sapi/{}", base_url(), path);
        let mut req = self
            .client
            .post(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("action", action), ("validationkey", &auth.validationkey)]);
        if let Some(body) = body {
            req = req.json(body);
        }
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(status_error(
                status,
                &raw,
                format!(
                    "{} failed (status {}): {}",
                    what,
                    status,
                    truncate_utf8(&raw, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw) {
            return Err(O2Error::api_sapi(&err, format!("{} failed: {}", what, err)));
        }
        Ok(raw)
    }

    /// What is in the trash, as the website lists it: the folders and
    /// files moved there, not what is inside a trashed folder. A page of
    /// `TRASH_PAGE` at a time.
    ///
    /// `POST /sapi/media/trash?action=get` with `{"data":{"max-page-size":200}}`,
    /// then `{"data":{"cursor":"…"}}` while the answer has a cursor.
    pub async fn trash_items(&self, auth: &AuthConfig) -> Result<TrashListing, O2Error> {
        let mut listing = TrashListing::default();
        let mut seen_items = HashSet::new();
        let mut seen_cursors = HashSet::new();
        let mut cursor: Option<String> = None;
        for _ in 0..TRASH_MAX_PAGES {
            let body = trash_page_body(cursor.as_deref());
            let raw = self
                .trash_post("media/trash", "get", Some(&body), "List the trash", auth)
                .await?;
            let (items, next) = parse_trash_page(&raw)?;
            for item in items {
                if seen_items.insert((item.kind.clone(), item.id)) {
                    listing.items.push(item);
                }
            }
            match next {
                None => return Ok(listing),
                // A cursor seen before would list the same pages forever.
                Some(c) if !seen_cursors.insert(c.clone()) => break,
                Some(c) => cursor = Some(c),
            }
        }
        listing.truncated = true;
        Ok(listing)
    }

    /// How many folders the trash lists, counted until there are `enough`
    /// (or the folders end: O2 Cloud lists them before the files, so the
    /// first page with a file ends them). At most the real count, which
    /// also has what is inside them.
    pub async fn trash_folders_at_least(
        &self,
        enough: usize,
        auth: &AuthConfig,
    ) -> Result<usize, O2Error> {
        let mut folders = HashSet::new();
        let mut seen_cursors = HashSet::new();
        let mut cursor: Option<String> = None;
        for _ in 0..TRASH_MAX_PAGES {
            let body = trash_page_body(cursor.as_deref());
            let raw = self
                .trash_post("media/trash", "get", Some(&body), "List the trash", auth)
                .await?;
            let (items, next) = parse_trash_page(&raw)?;
            let mut files = false;
            for item in items {
                match item.kind {
                    TrashKind::Folder => {
                        folders.insert(item.id);
                    }
                    _ => files = true,
                }
            }
            match next {
                _ if files || folders.len() >= enough => break,
                Some(c) if seen_cursors.insert(c.clone()) => cursor = Some(c),
                _ => break,
            }
        }
        Ok(folders.len())
    }

    /// Bring files back from the trash to their folders, all in one
    /// request (O2 Cloud restores none if one isn't in the trash).
    ///
    /// `POST /sapi/media?action=restore` with
    /// `{"data":{"pictures":[…],"videos":[…],"files":[…],"audios":[…]}}`
    pub async fn restore_trashed_files(
        &self,
        items: &[&TrashItem],
        auth: &AuthConfig,
    ) -> Result<(), O2Error> {
        let body = restore_files_body(items)?;
        self.trash_post("media", "restore", Some(&body), "Restore", auth)
            .await
            .map(drop)
    }

    /// Bring a folder back from the trash, with everything in it. Returns
    /// the name it has now: O2 Cloud adds ` (1)` when its parent has a
    /// folder of that name again.
    ///
    /// `POST /sapi/trash/folder?action=restore` with `{"data":{"id":N}}`
    pub async fn restore_trashed_folder(
        &self,
        item: &TrashItem,
        auth: &AuthConfig,
    ) -> Result<Option<String>, O2Error> {
        if item.kind != TrashKind::Folder || item.id == 0 {
            return Err(O2Error::Invalid(format!(
                "{} isn't a folder in the trash",
                item.id
            )));
        }
        let body = serde_json::json!({ "data": { "id": item.id } });
        let raw = self
            .trash_post(
                "trash/folder",
                "restore",
                Some(&body),
                "Restore folder",
                auth,
            )
            .await?;
        Ok(serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v["data"]["name"].as_str().map(str::to_string)))
    }

    /// Delete for good files or folders read from the trash.
    ///
    /// `POST /sapi/media?action=delete` with `{"data":{"ids":[…]}}` for
    /// files, `POST /sapi/media/folder?action=delete` with
    /// `{"data":{"folders":[…]}}` for folders (with what is in them).
    ///
    /// Beware: O2 Cloud deletes for good with these whatever the IDs are,
    /// in the trash or not, and answers success for an unknown ID or none
    /// at all; so they take only items read from the trash, and the caller
    /// checks they are still there and not in use.
    pub async fn purge_trashed(
        &self,
        items: &[&TrashItem],
        auth: &AuthConfig,
    ) -> Result<(), O2Error> {
        let (path, body) = purge_request(items)?;
        self.trash_post(path, "delete", Some(&body), "Delete for good", auth)
            .await
            .map(drop)
    }

    /// Delete for good everything in the trash, as the website's button
    /// does.
    ///
    /// `POST /sapi/media/trash?action=empty`
    pub async fn empty_trash(&self, auth: &AuthConfig) -> Result<(), O2Error> {
        self.trash_post("media/trash", "empty", None, "Empty the trash", auth)
            .await
            .map(drop)
    }

    /// The account's limits O2 Cloud gives out (how long the trash keeps
    /// things, how much a folder move or delete can take, the largest
    /// upload).
    ///
    /// `GET /sapi/system/information?action=get`
    pub async fn account_limits(&self, auth: &AuthConfig) -> Result<Limits, O2Error> {
        let url = format!("{}/sapi/system/information", base_url());
        let req = self
            .client
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("action", "get"), ("validationkey", &auth.validationkey)]);
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw = resp.text().await?;
        if !status.is_success() {
            return Err(O2Error::api_status(
                status,
                format!("System information failed (status {})", status),
            ));
        }
        parse_limits(&raw)
    }

    // ------------------------------------------------------------------
    // Upload
    // ------------------------------------------------------------------

    /// Upload a file in one request, as the web client does: a multipart
    /// body with the metadata JSON (`data`) and the file contents (`file`),
    /// streamed from disk. Sends the `meta.size` bytes of `path` that
    /// start at `offset`, so a large file can go up in parts. Returns the
    /// new media ID.
    ///
    /// `POST https://upload.cloud.o2online.es/sapi/upload?action=save`
    ///
    /// No `REQUEST_TIMEOUT`: large files can legitimately take longer.
    pub async fn upload_file(
        &self,
        meta: &UploadMeta,
        path: &std::path::Path,
        offset: u64,
        auth: &AuthConfig,
    ) -> Result<UploadEnd, O2Error> {
        let end = self.upload_file_once(meta, path, offset, auth).await?;
        #[cfg(debug_assertions)]
        let end = fake_unanswered(end, meta);
        Ok(end)
    }

    async fn upload_file_once(
        &self,
        meta: &UploadMeta,
        path: &std::path::Path,
        offset: u64,
        auth: &AuthConfig,
    ) -> Result<UploadEnd, O2Error> {
        let url = format!("{}/sapi/upload", upload_url());

        let metadata = serde_json::to_string(&RawRequest { data: meta })
            .map_err(|e| O2Error::api(format!("Failed to serialize upload metadata: {}", e)))?;

        // The streamed body can't be replayed, so a 429 or 503 is
        // retried here by reading the file again. A 429 is a refusal, and
        // so is a 503 that came before the whole file was sent; a 503
        // after it may come from a gateway once the server stored it, so
        // it isn't sent again blindly: whether it landed is checked, as
        // after a 502 or 504 (`UploadEnd::Unanswered`).
        let mut retry = 0;
        // What `--json-lines` hashed before this piece, to start again from.
        let hashed = crate::events::hash_snapshot();
        let mut progress;
        let resp = loop {
            crate::events::hash_restore(&hashed);
            progress = Progress::new();
            let sent = self
                .send_upload(&url, meta, &metadata, path, offset, auth, &progress)
                .await;
            let resp = match sent {
                Ok(resp) => resp,
                Err(e) if may_have_landed(None, progress.all_sent(), &e) => {
                    return Ok(UploadEnd::Unanswered(e))
                }
                Err(e) => return Err(e),
            };
            if !is_busy(resp.status(), progress.all_sent()) || retry >= BUSY_RETRIES {
                break resp;
            }
            let wait = busy_wait(&resp, retry);
            retry += 1;
            let mut fields = crate::events::retry_fields(
                "busy",
                retry,
                Some(wait),
                Some(resp.status().as_u16()),
                None,
            );
            fields["name"] = meta.name.clone().into();
            crate::events::emit("retry", fields.clone());
            crate::log::info(
                "retry",
                "upload turned away (busy); sending it again",
                fields,
            );
            tokio::time::sleep(crate::testing::wait(wait)).await;
        };

        let status = resp.status();
        let sent_all = progress.all_sent();
        let raw_body = match resp.text().await {
            Ok(body) => body,
            Err(e) => {
                let e = O2Error::from(e);
                return if may_have_landed(Some(status.as_u16()), sent_all, &e) {
                    Ok(UploadEnd::Unanswered(e))
                } else {
                    Err(e)
                };
            }
        };

        if !status.is_success() {
            let e = status_error(
                status,
                &raw_body,
                format!(
                    "Upload failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            );
            return if may_have_landed(Some(status.as_u16()), sent_all, &e) {
                Ok(UploadEnd::Unanswered(e))
            } else {
                Err(e)
            };
        }
        if let Some(err) = sapi_error(&raw_body) {
            return Err(O2Error::api_sapi(
                &err,
                format!(
                    "Upload rejected: {}{}",
                    err,
                    rejection_hint(&err, &meta.name)
                ),
            ));
        }

        match serde_json::from_str::<UploadResponse>(&raw_body) {
            Ok(resp_data) => Ok(UploadEnd::Stored(resp_data.id)),
            // Taken, but its ID got lost on the way.
            Err(e) => Ok(UploadEnd::Unanswered(O2Error::Parse(format!(
                "Failed to parse upload response: {} — body: {}",
                e,
                truncate_utf8(&raw_body, 300)
            )))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// Send one upload request: the metadata `metadata` and the
    /// `meta.size` bytes of `path` from `offset`, streamed from disk.
    async fn send_upload(
        &self,
        url: &str,
        meta: &UploadMeta,
        metadata: &str,
        path: &std::path::Path,
        offset: u64,
        auth: &AuthConfig,
        progress: &Progress,
    ) -> Result<reqwest::Response, O2Error> {
        use tokio::io::{AsyncReadExt, AsyncSeekExt};

        let open_err = |e: std::io::Error| {
            O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("Cannot open {} for upload: {}", path.display(), e),
            ))
        };
        let mut file = tokio::fs::File::open(path).await.map_err(open_err)?;
        if offset > 0 {
            file.seek(std::io::SeekFrom::Start(offset))
                .await
                .map_err(open_err)?;
        }
        // Counted for the progress bar (and `--json-lines`: progress and
        // SHA-256) as it's read to be sent. The HTTP client reads it in a
        // task of its own, so the file being tracked is taken along.
        let tracked = crate::events::current();
        // Followed to give the upload up if the connection dies.
        let moved = progress.clone();
        let size = meta.size;
        let mut read = 0u64;
        // With --bwlimit, each chunk waits for its turn before it's counted
        // (progress, hash and the stall watchdog all see the limited rate).
        let chunk_size = if crate::throttle::limited() {
            crate::throttle::CHUNK
        } else {
            4096
        };
        let reader = tokio_util::io::ReaderStream::with_capacity(file.take(meta.size), chunk_size);
        let limited = futures_util::StreamExt::then(reader, |chunk| async move {
            if let Ok(bytes) = &chunk {
                crate::throttle::take(bytes.len()).await;
            }
            chunk
        });
        let stream = futures_util::StreamExt::inspect(limited, move |chunk| {
            if let Ok(bytes) = chunk {
                crate::ui::count_bytes(bytes.len() as u64);
                if let Some(file) = &tracked {
                    file.sent(bytes);
                }
                read += bytes.len() as u64;
                if read >= size {
                    moved.finish();
                } else {
                    moved.touch();
                }
            }
        });
        let body = reqwest::Body::wrap_stream(stream);
        let file_part = reqwest::multipart::Part::stream_with_length(body, meta.size)
            .file_name(meta.name.clone())
            .mime_str(&meta.contenttype)?;
        let form = reqwest::multipart::Form::new()
            .text("data", metadata.to_string())
            .part("file", file_part);

        let req = self
            .client
            .post(url)
            .query(&[("action", "save"), ("validationkey", &auth.validationkey)])
            .header("referer", referer("/"))
            .multipart(form);
        if size == 0 {
            progress.finish();
        }
        watched(
            self.send_sapi(req, auth),
            "upload",
            progress,
            STALL_TIMEOUT,
            UPLOAD_ANSWER_TIMEOUT,
        )
        .await
        .map_err(|e| upload_stall_hint(e, crate::service::current(), progress.all_sent()))
    }

    // ------------------------------------------------------------------
    // Sharing, move & rename (requests as sent by the web client)
    // ------------------------------------------------------------------

    /// POST a JSON body to a SAPI endpoint and return the raw response,
    /// failing on a non-2xx status or an error envelope. `what` names the
    /// operation in error messages.
    async fn sapi_post_json(
        &self,
        path: &str,
        action: &str,
        body: &serde_json::Value,
        auth: &AuthConfig,
        what: &str,
    ) -> Result<String, O2Error> {
        retry_while_validating(|| self.sapi_post_json_once(path, action, body, auth, what)).await
    }

    async fn sapi_post_json_once(
        &self,
        path: &str,
        action: &str,
        body: &serde_json::Value,
        auth: &AuthConfig,
        what: &str,
    ) -> Result<String, O2Error> {
        let url = format!("{}{}", base_url(), path);
        let req = self
            .client
            .post(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[("action", action), ("validationkey", &auth.validationkey)])
            .json(body);
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw_body = resp.text().await?;
        if !status.is_success() {
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "{} failed (status {}): {}",
                    what,
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw_body) {
            return Err(O2Error::api_sapi(
                &err,
                format!("{} failed: {}{}", what, err, limit_hint(&err)),
            ));
        }
        Ok(raw_body)
    }

    /// Create a public link to a folder.
    ///
    /// `POST /sapi/link/folder?action=save` with `{"data":{"folderid":<id>}}`
    pub async fn share_folder(
        &self,
        folder_id: u64,
        auth: &AuthConfig,
    ) -> Result<SharedLink, O2Error> {
        let body = serde_json::json!({ "data": { "folderid": folder_id } });
        let raw = self
            .sapi_post_json("/sapi/link/folder", "save", &body, auth, "Share folder")
            .await?;
        let resp: RawResponse<SharedLink> = parse_json(&raw, "share folder response")?;
        Ok(resp.data)
    }

    /// Create a public link to a set of files.
    ///
    /// `POST /sapi/media/set?action=save` with `{"data":{"set":{"items":[<id>, ...]}}}`
    pub async fn share_files(
        &self,
        media_ids: &[u64],
        auth: &AuthConfig,
    ) -> Result<SharedLink, O2Error> {
        let body = serde_json::json!({ "data": { "set": { "items": media_ids } } });
        let raw = self
            .sapi_post_json("/sapi/media/set", "save", &body, auth, "Share file")
            .await?;
        // Unlike folder links, the set's id and url are at the top level.
        parse_json(&raw, "share file response")
    }

    /// List the account's links to files (`share <file>` makes them: a
    /// "media set" each), as O2's website lists them.
    ///
    /// `GET /sapi/media/set?action=list-media-sets`
    pub async fn list_file_links(&self, auth: &AuthConfig) -> Result<Vec<FileLink>, O2Error> {
        #[derive(Deserialize)]
        struct LinkList {
            #[serde(default)]
            links: Vec<FileLink>,
        }
        let url = format!("{}/sapi/media/set", base_url());
        let req = self.client.get(&url).timeout(REQUEST_TIMEOUT).query(&[
            ("action", "list-media-sets"),
            ("validationkey", &auth.validationkey),
        ]);
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw_body = resp.text().await?;
        if !status.is_success() {
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "List shared files failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw_body) {
            return Err(O2Error::api_sapi(
                &err,
                format!("List shared files failed: {}", err),
            ));
        }
        // With none, O2 may leave `data` out.
        #[derive(Deserialize)]
        struct Body {
            #[serde(default)]
            data: Option<LinkList>,
        }
        let resp: Body = parse_json(&raw_body, "shared files")?;
        Ok(resp.data.map(|d| d.links).unwrap_or_default())
    }

    /// Delete links to files by their ID.
    ///
    /// `POST /sapi/media/set?action=delete` with `{"data":{"ids":[<id>, ...]}}`
    pub async fn delete_file_links(&self, ids: &[u64], auth: &AuthConfig) -> Result<(), O2Error> {
        let body = serde_json::json!({ "data": { "ids": ids } });
        self.sapi_post_json("/sapi/media/set", "delete", &body, auth, "Unshare files")
            .await?;
        Ok(())
    }

    /// List the account's public folder links.
    ///
    /// `POST /sapi/link?action=get` with `{"data":{}}`
    pub async fn list_links(&self, auth: &AuthConfig) -> Result<Vec<PublicLink>, O2Error> {
        #[derive(Deserialize)]
        struct LinkList {
            #[serde(default)]
            links: Vec<PublicLink>,
        }
        let body = serde_json::json!({ "data": {} });
        let raw = self
            .sapi_post_json("/sapi/link", "get", &body, auth, "List shared links")
            .await?;
        let resp: RawResponse<LinkList> = parse_json(&raw, "link list")?;
        Ok(resp.data.links)
    }

    /// Delete public links by link ID.
    ///
    /// `POST /sapi/link?action=delete` with `{"data":{"ids":[<id>, ...]}}`
    pub async fn delete_links(&self, link_ids: &[u64], auth: &AuthConfig) -> Result<(), O2Error> {
        let body = serde_json::json!({ "data": { "ids": link_ids } });
        self.sapi_post_json("/sapi/link", "delete", &body, auth, "Unshare")
            .await?;
        Ok(())
    }

    /// Change a file's metadata — `{"name": ...}` to rename it or
    /// `{"folderid": ...}` to move it. `current_name` is the file's name
    /// on the server, which tells which route SAPI wants (see
    /// `media_kind`); if that route answers that it has no such file,
    /// the others are tried.
    ///
    /// `POST /sapi/upload/<kind>?action=save-metadata`, form-encoded
    /// `data={"data":{"id":<id>, ...changes}}`
    pub async fn update_file(
        &self,
        media_id: u64,
        current_name: &str,
        changes: serde_json::Value,
        auth: &AuthConfig,
    ) -> Result<(), O2Error> {
        let new_name = changes["name"].as_str().unwrap_or(current_name);
        if let Some(problem) = file_name_problem(new_name) {
            return Err(O2Error::Invalid(format!(
                "can't name the file so: {}",
                problem
            )));
        }
        // The guesses from the names first, then every other route, in
        // case the server classes an extension differently.
        let mut kinds: Vec<&str> = Vec::new();
        for kind in [
            media_kind(current_name),
            media_kind(new_name),
            "file",
            "picture",
            "video",
            "audio",
        ] {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }

        let mut last_err = None;
        for kind in kinds {
            match retry_while_validating(|| self.update_file_once(kind, media_id, &changes, auth))
                .await
            {
                Ok(()) => return Ok(()),
                // MED-1005 ("Unable to retrieve media with given id") is
                // the answer of a route for another kind of file: try the
                // next. Any other error is the real one.
                Err(e) if e.sapi_code() == Some("MED-1005") => last_err = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| O2Error::api("Update file failed")))
    }

    async fn update_file_once(
        &self,
        kind: &str,
        media_id: u64,
        changes: &serde_json::Value,
        auth: &AuthConfig,
    ) -> Result<(), O2Error> {
        let mut data = serde_json::json!({ "id": media_id });
        if let (Some(obj), Some(changes)) = (data.as_object_mut(), changes.as_object()) {
            obj.extend(changes.clone());
        }
        // As ASCII: the server reads this form's bytes as Latin-1, so a
        // name sent as UTF-8 came out garbled ("Ã±" for "ñ").
        let form_value = ascii_json(&serde_json::json!({ "data": data }).to_string());

        let url = format!("{}/sapi/upload/{}", base_url(), kind);
        let req = self
            .client
            .post(&url)
            .timeout(REQUEST_TIMEOUT)
            .query(&[
                ("action", "save-metadata"),
                ("validationkey", &auth.validationkey),
            ])
            .form(&[("data", form_value)]);
        let resp = self.send_sapi(req, auth).await?;
        let status = resp.status();
        let raw_body = resp.text().await?;
        if !status.is_success() {
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "Update file failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 300)
                ),
            ));
        }
        if let Some(err) = sapi_error(&raw_body) {
            return Err(O2Error::api_sapi(
                &err,
                format!("Update file failed: {}{}", err, limit_hint(&err)),
            ));
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Download
    // ------------------------------------------------------------------

    /// Download a file from its signed URL (from the `url` field in the
    /// media listing response) and append it to `file` (at `path`, named
    /// in errors), streaming it instead of buffering the whole file in
    /// memory. Returns the byte count written; fails if `expected_size`
    /// is given and a different number of bytes arrives (a cut
    /// download). Leaves removing the partial file to the caller.
    pub async fn download_into(
        &self,
        download_url: &str,
        file: &mut tokio::fs::File,
        path: &std::path::Path,
        expected_size: Option<u64>,
    ) -> Result<u64, O2Error> {
        let resp = within(STALL_TIMEOUT, "download", async {
            Ok(self.client.get(download_url).send_traced().await?)
        })
        .await?;

        let status = resp.status();
        if !status.is_success() {
            let raw_body = within(STALL_TIMEOUT, "download", async { Ok(resp.text().await?) })
                .await
                .unwrap_or_default();
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "Download failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 200)
                ),
            ));
        }

        // SAPI can answer a download with a 200 and a JSON error instead
        // of the file. A small JSON body is read first to tell that apart
        // from a JSON file of the user's: an error envelope whose length
        // isn't the file's size is an error.
        let is_json = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("json") || ct.contains("javascript"));
        // Without a Content-Length, go by the size the listing gave.
        let small = resp
            .content_length()
            .or(expected_size)
            .is_none_or(|n| n <= 1 << 20);
        let total = if is_json && small {
            let bytes = within(STALL_TIMEOUT, "download", async { Ok(resp.bytes().await?) })
                .await?
                .to_vec();
            if expected_size != Some(bytes.len() as u64) {
                if let Some(err) = std::str::from_utf8(&bytes).ok().and_then(sapi_error) {
                    return Err(O2Error::api_sapi(&err, format!("Download failed: {}", err)));
                }
            }
            crate::throttle::take(bytes.len()).await;
            Self::write_bytes_to_file(&bytes, file, path).await?
        } else {
            Self::stream_response_to_file(resp, file, path).await?
        };
        match expected_size {
            Some(size) if size != total => Err(O2Error::api(format!(
                "Download incomplete: got {} of {} bytes",
                total, size
            ))),
            _ => Ok(total),
        }
    }

    /// Download one file into `file` from position `base` on, where an
    /// earlier attempt left its first `offset` bytes (so `file` is
    /// `base + offset` long). The rest is asked for with a `Range` request
    /// (O2 answers 206 to it, checked live) and appended; if the server
    /// sends the whole file instead, `file` is cut back to `base` and it is
    /// written from the start. Returns the file's length (`offset` plus
    /// what arrived); fails if that isn't `expected_size`.
    pub async fn download_resuming(
        &self,
        download_url: &str,
        file: &mut tokio::fs::File,
        path: &std::path::Path,
        base: u64,
        offset: u64,
        expected_size: Option<u64>,
    ) -> Result<u64, O2Error> {
        use tokio::io::AsyncSeekExt;
        if expected_size == Some(offset) && offset > 0 {
            return Ok(offset);
        }
        if offset == 0 {
            file.set_len(base).await?;
            file.seek(std::io::SeekFrom::Start(base)).await?;
            return self
                .download_into(download_url, file, path, expected_size)
                .await;
        }
        let resp = within(STALL_TIMEOUT, "download", async {
            Ok(self
                .client
                .get(download_url)
                .header(header::RANGE, format!("bytes={}-", offset))
                .send_traced()
                .await?)
        })
        .await?;
        let status = resp.status();
        let total = if status == reqwest::StatusCode::PARTIAL_CONTENT {
            file.seek(std::io::SeekFrom::Start(base + offset)).await?;
            offset + Self::stream_response_to_file(resp, file, path).await?
        } else if status.is_success() {
            drop(resp);
            file.set_len(base).await?;
            file.seek(std::io::SeekFrom::Start(base)).await?;
            return self
                .download_into(download_url, file, path, expected_size)
                .await;
        } else {
            let raw_body = within(STALL_TIMEOUT, "download", async { Ok(resp.text().await?) })
                .await
                .unwrap_or_default();
            return Err(status_error(
                status,
                &raw_body,
                format!(
                    "Download failed (status {}): {}",
                    status,
                    truncate_utf8(&raw_body, 200)
                ),
            ));
        };
        match expected_size {
            Some(size) if size != total => Err(O2Error::api(format!(
                "Download incomplete: got {} of {} bytes",
                total, size
            ))),
            _ => Ok(total),
        }
    }

    async fn write_bytes_to_file(
        bytes: &[u8],
        file: &mut tokio::fs::File,
        path: &std::path::Path,
    ) -> Result<u64, O2Error> {
        use tokio::io::AsyncWriteExt;

        file.write_all(bytes).await.map_err(|e| {
            O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("Cannot write to {}: {}", path.display(), e),
            ))
        })?;
        crate::ui::add_bytes(bytes.len() as u64);
        file.flush().await.map_err(|e| {
            O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("Cannot flush {}: {}", path.display(), e),
            ))
        })?;
        Ok(bytes.len() as u64)
    }

    async fn stream_response_to_file(
        resp: reqwest::Response,
        file: &mut tokio::fs::File,
        path: &std::path::Path,
    ) -> Result<u64, O2Error> {
        Self::stream_to_file(resp.bytes_stream(), file, path, STALL_TIMEOUT).await
    }

    /// Write `stream` into `file`, giving it up if no chunk arrives for
    /// `stall`.
    async fn stream_to_file<S, B, E>(
        stream: S,
        file: &mut tokio::fs::File,
        path: &std::path::Path,
        stall: Duration,
    ) -> Result<u64, O2Error>
    where
        S: futures_util::Stream<Item = Result<B, E>>,
        B: AsRef<[u8]>,
        O2Error: From<E>,
    {
        use futures_util::StreamExt;
        use tokio::io::AsyncWriteExt;

        let mut stream = std::pin::pin!(stream);
        let mut total: u64 = 0;
        loop {
            let chunk = match tokio::time::timeout(stall, stream.next()).await {
                Err(_) => return Err(stalled("download", stall)),
                Ok(None) => break,
                Ok(Some(chunk)) => chunk?,
            };
            let chunk = chunk.as_ref();
            // --bwlimit: waited here, outside the stall timeout above, so
            // a slow limit is never taken for a dead connection.
            crate::throttle::take(chunk.len()).await;
            file.write_all(chunk).await.map_err(|e| {
                O2Error::Io(std::io::Error::new(
                    e.kind(),
                    format!("Cannot write to {}: {}", path.display(), e),
                ))
            })?;
            total += chunk.len() as u64;
            crate::ui::add_bytes(chunk.len() as u64);
        }
        file.flush().await.map_err(|e| {
            O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("Cannot flush {}: {}", path.display(), e),
            ))
        })?;

        Ok(total)
    }
}

/// Create `path` for writing, failing if it already exists, so an
/// existing local file is never overwritten (nor removed by the cleanup
/// after a failed download).
pub async fn create_new_file(path: &std::path::Path) -> Result<tokio::fs::File, O2Error> {
    tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .map_err(|e| {
            O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("Cannot create {}: {}", path.display(), e),
            ))
        })
}

// ======================================================================
// Request / Response Types
// ======================================================================

/// Generic wrapper used by the SAPI: `{"data": { ... }}`
#[derive(Debug, Deserialize)]
struct RawResponse<T> {
    data: T,
}

/// Generic request wrapper: `{"data": { ... }}`
#[derive(Debug, Serialize)]
struct RawRequest<T: Serialize> {
    data: T,
}

// -- System Information ------------------------------------------------

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct SystemInfo {
    #[serde(rename = "sapiversion")]
    pub sapi_version: String,
    #[serde(rename = "production-environment")]
    pub production_environment: String,
    pub logininfo: Option<LoginInfo>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct LoginInfo {
    pub supportedtypes: Option<String>,
    pub oauthinfo: Option<OAuthInfo>,
    pub loginfields: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct OAuthInfo {
    pub enabled: Option<bool>,
    pub authorizationcodeurl: Option<String>,
    pub accesstokenurl: Option<String>,
}

// -- OAuth login -------------------------------------------------------

/// Session cookies returned by the OAuth login callback.
#[derive(Debug)]
pub struct SessionTokens {
    pub jsessionid: String,
    pub validationkey: String,
}

// -- Login -------------------------------------------------------------

/// OIDC token response from Telefónica's `/token` endpoint (mobile-app
/// OAuth flow).
#[derive(Debug, Deserialize)]
struct OidcToken {
    access_token: String,
    #[serde(default)]
    expires_in: serde_json::Value,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    id_token: String,
}

impl OidcToken {
    /// Base64 of the `{"data":{...}}` JSON the app sends as the
    /// `authorization: oauth <...>` value to `/sapi/login/oauth`.
    fn sapi_wrapper(&self) -> String {
        use base64::Engine;
        let expires_in = match &self.expires_in {
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::String(s) => s.clone(),
            _ => "3600".to_string(),
        };
        // The first-login token the app presents carries only the raw
        // OIDC fields plus `platform` and `lastrefreshdate: 0`, in this
        // order. The `0` marks it as never-refreshed, so the server
        // answers 200 with the real, enriched token (tokentype/scope/
        // keepmelogged and a live lastrefreshdate) to store for later
        // renewals. Presenting the full renewal shape here instead makes
        // the server answer 302 without a token in the body. A struct
        // (not `json!`) keeps the fields in the app's order.
        #[derive(Serialize)]
        struct FirstLoginData<'a> {
            refreshtoken: &'a str,
            accesstoken: &'a str,
            id_token: &'a str,
            expiresin: String,
            platform: &'a str,
            lastrefreshdate: u8,
        }
        #[derive(Serialize)]
        struct FirstLoginPayload<'a> {
            data: FirstLoginData<'a>,
        }
        let payload = FirstLoginPayload {
            data: FirstLoginData {
                refreshtoken: &self.refresh_token,
                accesstoken: &self.access_token,
                id_token: &self.id_token,
                expiresin: expires_in,
                platform: "ios",
                lastrefreshdate: 0,
            },
        };
        let json = serde_json::to_string(&payload).unwrap_or_default();
        base64::engine::general_purpose::STANDARD.encode(json.as_bytes())
    }
}

#[derive(Debug)]
#[allow(dead_code)]
pub struct LoginResponse {
    pub access_token: String,
    pub jsessionid: String,
    pub validationkey: String,
    pub encryption_token: String,
}

/// The session a `/sapi/login/oauth` call hands back. `access_token` and
/// `encryption_token` are only present on the renewal (JSON body) shape;
/// the first-login (cookie) shape leaves them `None`.
struct SapiSession {
    jsessionid: String,
    validationkey: String,
    access_token: Option<String>,
    encryption_token: Option<String>,
}

// -- Folder / Media Listing -------------------------------------------

/// A folder entry returned by `POST /sapi/media/folder?action=get`.
#[derive(Debug, Deserialize)]
pub struct FolderEntry {
    #[serde(deserialize_with = "deserialize_id")]
    pub id: u64,
    /// Empty for a folder O2 Cloud keeps with no name: one created with a
    /// name of only emoji, which it drops. O2 sends no `name` for it, and
    /// failing on it would leave the whole account unusable.
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_id")]
    pub parentid: u64,
}

/// Storage figures from `get-storage-space`, in bytes.
/// A feature of the account (`GET /sapi/features`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Feature {
    pub name: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct StorageSpace {
    pub quota: u64,
    pub used: u64,
    pub free: u64,
    /// Bytes in the trash.
    #[serde(default)]
    pub softdeleted: u64,
    /// The plan has no storage limit.
    #[serde(default)]
    pub nolimit: bool,
}

/// How an upload request ended.
#[derive(Debug)]
pub enum UploadEnd {
    /// Taken: its new ID.
    Stored(u64),
    /// All of it was sent, but the answer didn't say it was taken: the
    /// gateway gave up waiting (`502`, `504`), the connection went dead,
    /// or a `2xx` couldn't be read. O2 Cloud may well have stored it (seen
    /// listed minutes after a `504`). The error, if it hasn't.
    Unanswered(O2Error),
}

/// Whether an upload that ended in `e` (with `status`, if one came) may
/// have been stored all the same: only once the whole body was sent.
/// JSON text with every non-ASCII character written as a `\uXXXX`
/// escape (a surrogate pair above U+FFFF), which any JSON reader takes as
/// the same text. Outside strings, serde_json's output is ASCII already.
fn ascii_json(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{:04x}", unit));
            }
        }
    }
    out
}

fn may_have_landed(status: Option<u16>, sent_all: bool, e: &O2Error) -> bool {
    if !sent_all {
        return false;
    }
    match status {
        // A gateway's answer (bad gateway, unavailable, timeout): the
        // server behind it may have stored it.
        Some(502) | Some(503) | Some(504) => true,
        Some(s) if (200..300).contains(&s) => true,
        Some(_) => false,
        // Not a connection that never reached the server.
        None => match e {
            O2Error::Http(err) => !(err.is_connect() || err.is_builder()),
            O2Error::Stalled(_) => true,
            _ => false,
        },
    }
}

/// For tests on a real account (debug builds only): `O2CLOUD_FAKE_UNANSWERED=n`
/// turns the n-th upload taken into an unanswered one, as if a `504` had
/// come, after it was stored.
#[cfg(debug_assertions)]
fn fake_unanswered(end: UploadEnd, meta: &UploadMeta) -> UploadEnd {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let (UploadEnd::Stored(id), Some(n)) = (
        &end,
        std::env::var("O2CLOUD_FAKE_UNANSWERED")
            .ok()
            .and_then(|v| v.parse::<u64>().ok()),
    ) else {
        return end;
    };
    if COUNT.fetch_add(1, Ordering::Relaxed) + 1 != n {
        return end;
    }
    eprintln!("[test] faking a 504 for {} (stored as {})", meta.name, id);
    crate::log::info(
        "upload",
        "fake 504",
        serde_json::json!({ "name": meta.name, "id": id }),
    );
    UploadEnd::Unanswered(O2Error::api_status(
        reqwest::StatusCode::GATEWAY_TIMEOUT,
        "Upload failed (status 504 Gateway Timeout): (faked for a test)",
    ))
}

/// Items per page of the trash listing (what the website asks for).
const TRASH_PAGE: u32 = 200;
/// The most pages of the trash listed (a million items): a server that
/// kept answering with new cursors would otherwise list forever.
const TRASH_MAX_PAGES: usize = 5000;
/// The most items restored or deleted for good in one request.
pub const TRASH_CHUNK: usize = 100;

/// What an item in the trash is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TrashKind {
    Folder,
    File,
    /// A `type` this CLI doesn't know: listed, never restored or deleted.
    Unknown(String),
}

/// Something in the trash.
#[derive(Debug, Clone, PartialEq)]
pub struct TrashItem {
    pub id: u64,
    pub kind: TrashKind,
    /// Empty for a folder O2 Cloud keeps with no name.
    pub name: String,
    /// For a file: `picture`, `video`, `audio` or `file`.
    pub mediatype: Option<String>,
    /// For a file, in bytes.
    pub size: Option<u64>,
    /// When it was moved to the trash (Unix ms).
    pub deleted_ms: Option<u64>,
    /// Where a file came from (`omh`: O2 Cloud itself).
    pub origin: Option<String>,
}

/// The trash, as listed.
#[derive(Debug, Default)]
pub struct TrashListing {
    pub items: Vec<TrashItem>,
    /// The listing stopped before its end (the server kept answering with
    /// cursors already seen, or too many pages).
    pub truncated: bool,
}

/// The body asking for a page of the trash.
fn trash_page_body(cursor: Option<&str>) -> serde_json::Value {
    match cursor {
        Some(c) => serde_json::json!({ "data": { "cursor": c } }),
        None => serde_json::json!({ "data": { "max-page-size": TRASH_PAGE } }),
    }
}

/// A number O2 Cloud may send as a number or as a string.
fn json_u64(v: &serde_json::Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Parse a page of the trash: `{"data":{"entries":[…],"cursor":"…"}}`.
/// Returns its items and the next page's cursor, if any.
fn parse_trash_page(raw: &str) -> Result<(Vec<TrashItem>, Option<String>), O2Error> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
        O2Error::Parse(format!(
            "Failed to parse the trash: {} — body: {}",
            e,
            truncate_utf8(raw, 300)
        ))
    })?;
    // Anything but the shape it has would read as an empty trash, and a
    // check afterwards would take everything for done.
    let data = &v["data"];
    if !data.is_object() || !(data["entries"].is_null() || data["entries"].is_array()) {
        return Err(O2Error::Parse(format!(
            "Unexpected trash listing: {}",
            truncate_utf8(raw, 300)
        )));
    }
    let entries = data["entries"].as_array().cloned().unwrap_or_default();
    let mut items = Vec::new();
    for e in &entries {
        // An entry without an ID can't be restored or deleted, nor told
        // apart from another.
        let Some(id) = json_u64(&e["id"]).filter(|&id| id != 0) else {
            continue;
        };
        let kind = match e["type"].as_str().unwrap_or("") {
            "folder" => TrashKind::Folder,
            "media" => TrashKind::File,
            other => TrashKind::Unknown(other.to_string()),
        };
        items.push(TrashItem {
            id,
            name: e["name"].as_str().unwrap_or("").to_string(),
            mediatype: e["mediatype"].as_str().map(str::to_string),
            size: json_u64(&e["size"]),
            deleted_ms: json_u64(&e["date"]),
            origin: e["origin"].as_str().map(str::to_string),
            kind,
        });
    }
    let cursor = data["cursor"]
        .as_str()
        .filter(|c| !c.is_empty())
        .map(str::to_string);
    Ok((items, cursor))
}

/// Whether a file from the trash is of a kind O2 Cloud's restore request
/// takes.
pub fn restorable_file(item: &TrashItem) -> bool {
    item.kind == TrashKind::File && restore_key(item.mediatype.as_deref()).is_some()
}

/// The key a file's ID goes under to restore it, by its `mediatype`.
fn restore_key(mediatype: Option<&str>) -> Option<&'static str> {
    match mediatype? {
        "picture" => Some("pictures"),
        "video" => Some("videos"),
        "file" => Some("files"),
        "audio" => Some("audios"),
        _ => None,
    }
}

/// The body restoring `items` (files from the trash), their IDs grouped by
/// kind of file. Refuses none, a folder, or a kind of file it can't name.
fn restore_files_body(items: &[&TrashItem]) -> Result<serde_json::Value, O2Error> {
    if items.is_empty() {
        return Err(O2Error::Invalid("nothing to restore".into()));
    }
    let mut groups: std::collections::BTreeMap<&str, Vec<u64>> = Default::default();
    for item in items {
        if item.kind != TrashKind::File || item.id == 0 {
            return Err(O2Error::Invalid(format!(
                "{} isn't a file in the trash",
                item.id
            )));
        }
        let key = restore_key(item.mediatype.as_deref()).ok_or_else(|| {
            O2Error::Invalid(format!(
                "{}: {cloud}'s trash says it's a '{}', which this version can't restore",
                item.id,
                item.mediatype.as_deref().unwrap_or("?"),
                cloud = crate::service::name()
            ))
        })?;
        groups.entry(key).or_default().push(item.id);
    }
    Ok(serde_json::json!({ "data": groups }))
}

/// The path and body deleting `items` for good: all files or all folders
/// from the trash, at least one, none with ID 0. Anything else is refused
/// here, as the server would take any list, even an empty one.
fn purge_request(items: &[&TrashItem]) -> Result<(&'static str, serde_json::Value), O2Error> {
    let Some(first) = items.first() else {
        return Err(O2Error::Invalid("nothing to delete for good".into()));
    };
    let kind = first.kind.clone();
    if kind == TrashKind::Folder || kind == TrashKind::File {
        if let Some(bad) = items.iter().find(|i| i.kind != kind || i.id == 0) {
            return Err(O2Error::Invalid(format!(
                "{} can't be deleted for good with the others",
                bad.id
            )));
        }
    } else {
        return Err(O2Error::Invalid(format!(
            "{} is something this version can't delete for good",
            first.id
        )));
    }
    let ids: Vec<u64> = items.iter().map(|i| i.id).collect();
    Ok(match kind {
        TrashKind::Folder => (
            "media/folder",
            serde_json::json!({ "data": { "folders": ids } }),
        ),
        _ => ("media", serde_json::json!({ "data": { "ids": ids } })),
    })
}

/// Limits O2 Cloud gives out for the account; `None` when it doesn't say.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Limits {
    /// How long something stays in the trash before O2 Cloud deletes it.
    pub trash_expiry_minutes: Option<u64>,
    /// The most items a folder move can take.
    pub folder_move_items: Option<u64>,
    /// The most items a folder delete can take.
    pub folder_delete_items: Option<u64>,
    /// The largest file an upload takes, in MB.
    pub max_upload_mb: Option<u64>,
}

/// Parse `/sapi/system/information`: a flat object (or one under
/// `data`) whose limits are strings of digits.
fn parse_limits(raw: &str) -> Result<Limits, O2Error> {
    let v: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| O2Error::Parse(format!("Failed to parse system information: {}", e)))?;
    let o = if v.get("data").is_some_and(|d| d.is_object()) {
        &v["data"]
    } else {
        &v
    };
    // 0 would mean no limit, or none set: as good as not said.
    let get = |key: &str| o.get(key).and_then(json_u64).filter(|&n| n > 0);
    Ok(Limits {
        trash_expiry_minutes: get("trash.cleanup.items-expire-time-in-minutes"),
        folder_move_items: get("folders.move-updates-limit"),
        folder_delete_items: get("folders.softdelete-updates-limit"),
        max_upload_mb: get("sapi.upload.max-size-in-mb"),
    })
}

/// A label: a set of photos and videos. Albums are made by people
/// (`origin` `omh`, or `shared_label` when shared); O2 Cloud makes the
/// rest by itself: places (`geolocalized`), people (`face`, once face
/// recognition is turned on) and moments (`flashback`, `event`).
#[derive(Debug, Clone, Deserialize)]
pub struct Label {
    #[serde(rename = "labelid")]
    pub id: u64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub origin: Option<String>,
    /// The IDs of its photos and videos.
    #[serde(default)]
    pub items: Vec<u64>,
    /// When it happened (Unix ms).
    #[serde(default)]
    pub date: Option<u64>,
    /// The photo shown as its cover.
    #[serde(default)]
    pub coverid: Option<u64>,
    /// A person's cover with where the face is in it.
    #[serde(default)]
    pub cover: Option<LabelCover>,
}

/// A person's cover: the photo, and the box around the face in it.
#[derive(Debug, Clone, Deserialize)]
pub struct LabelCover {
    /// The photo the face is in.
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub boundary: Option<FaceBox>,
}

/// Where a face is, in percent of the picture from its top left.
#[derive(Debug, Clone, Deserialize)]
pub struct FaceBox {
    pub upperleft: Point,
    pub lowerright: Point,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// What O2 knows of a photo or video besides its file: its kind, its EXIF
/// data and its thumbnails. Asked for only where it's shown.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MediaDetails {
    /// `picture`, `video`, `audio` or `file`.
    #[serde(default)]
    pub mediatype: Option<String>,
    /// Values are strings as O2 sends them; anything else is kept as is
    /// rather than failing the whole item.
    #[serde(default)]
    pub exif: HashMap<String, serde_json::Value>,
    #[serde(default, deserialize_with = "lenient_thumbnails")]
    pub thumbnails: Vec<Thumbnail>,
    /// For music, a JSON string with its `duration` (milliseconds), its
    /// format and, from the file's tags, `title`, `artist`, `album`,
    /// `track_number` (`7` or `7/12`) and `genre`. Only O2's lists by kind
    /// have it: asking for it by ID is rejected (COM-1021).
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
}

/// A thumbnail of a photo or video. Its URL is signed: it opens without
/// the session, for a while, though O2 answers 403 to a request with no
/// `User-Agent` (a browser always sends one).
#[derive(Debug, Clone)]
pub struct Thumbnail {
    pub w: u32,
    pub h: u32,
    pub url: String,
}

/// Thumbnails as O2 sends them, sizes as numbers or strings; one without
/// a URL is left out.
fn lenient_thumbnails<'de, D>(deserializer: D) -> Result<Vec<Thumbnail>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let number = |v: Option<&serde_json::Value>| -> u32 {
        v.and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()))
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0)
    };
    Ok(value
        .as_ref()
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|t| {
                    Some(Thumbnail {
                        w: number(t.get("w")),
                        h: number(t.get("h")),
                        url: t.get("url")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

impl Thumbnail {
    /// The URL to open, with the server in front of O2's relative ones.
    pub fn absolute_url(&self) -> String {
        absolute_url(&self.url)
    }
}

/// An O2 URL to open: O2 gives most as paths on its own server.
pub fn absolute_url(url: &str) -> String {
    url::Url::parse(&base_url())
        .and_then(|base| base.join(url))
        .map(String::from)
        .unwrap_or_else(|_| format!("{}/{}", base_url(), url.trim_start_matches('/')))
}

impl MediaDetails {
    /// Where the photo was taken, from its EXIF GPS data: (latitude,
    /// longitude) in degrees.
    pub fn location(&self) -> Option<(f64, f64)> {
        let text = |key: &str| self.exif.get(key).and_then(serde_json::Value::as_str);
        let lat = gps_degrees(text("GPS Latitude")?, text("GPS Latitude Ref"))?;
        let lon = gps_degrees(text("GPS Longitude")?, text("GPS Longitude Ref"))?;
        let valid = (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon);
        // 0,0 is what some cameras write when they had no fix.
        (valid && (lat, lon) != (0.0, 0.0)).then_some((lat, lon))
    }

    /// The smallest thumbnail and the largest one (for a list, and to
    /// look at the photo).
    pub fn thumbnail_and_preview(&self) -> (Option<&Thumbnail>, Option<&Thumbnail>) {
        let area = |t: &&Thumbnail| u64::from(t.w) * u64::from(t.h);
        (
            self.thumbnails.iter().min_by_key(area),
            self.thumbnails.iter().max_by_key(area),
        )
    }

    /// `metadata` as JSON (O2 sends it as a JSON string).
    fn metadata_json(&self) -> Option<serde_json::Value> {
        match &self.metadata {
            Some(serde_json::Value::String(text)) => serde_json::from_str(text).ok(),
            Some(value) => Some(value.clone()),
            None => None,
        }
    }

    /// One of a song's tags, as text; `None` if it's missing or blank.
    pub fn tag(&self, key: &str) -> Option<String> {
        let metadata = self.metadata_json()?;
        let text = match metadata.get(key)? {
            serde_json::Value::String(s) => s.trim().to_string(),
            serde_json::Value::Number(n) => n.to_string(),
            _ => return None,
        };
        (!text.is_empty()).then_some(text)
    }

    /// A song's track number: `7` from `7` or `7/12`.
    pub fn track(&self) -> Option<u32> {
        let tag = self.tag("track_number")?;
        tag.split('/')
            .next()?
            .trim()
            .parse()
            .ok()
            .filter(|&n| n > 0)
    }

    /// A song's length in seconds (O2 gives milliseconds).
    pub fn duration(&self) -> Option<f64> {
        let metadata = self.metadata_json()?;
        let duration = metadata.get("duration")?;
        let ms = duration
            .as_f64()
            .or_else(|| duration.as_str().and_then(|d| d.parse::<f64>().ok()))?;
        Some(ms / 1000.0)
    }
}

/// EXIF GPS degrees as O2 gives them, `40° 25' 1.2" N` or `-3° 42' 3" W`,
/// in signed decimal degrees. O2 writes both a minus sign and the
/// hemisphere for the west: the sign comes from either, once.
fn gps_degrees(value: &str, reference: Option<&str>) -> Option<f64> {
    // Decimal commas, rationals (`40/1`) and exponents aren't O2's format:
    // better no location than a wrong one.
    let chars: Vec<char> = value.chars().collect();
    let exponent = chars.windows(3).any(|w| {
        w[0].is_ascii_digit()
            && matches!(w[1], 'e' | 'E')
            && (w[2].is_ascii_digit() || matches!(w[2], '+' | '-'))
    });
    if value.contains([',', '/']) || exponent {
        return None;
    }
    let numbers: Vec<f64> = value
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|part| !part.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let (deg, min, sec) = match numbers.as_slice() {
        [d] => (*d, 0.0, 0.0),
        [d, m] => (*d, *m, 0.0),
        [d, m, s] => (*d, *m, *s),
        _ => return None,
    };
    if min >= 60.0 || sec >= 60.0 {
        return None;
    }
    let magnitude = deg + min / 60.0 + sec / 3600.0;
    // `S`, `W`, `South`, `west`…: by its first letter.
    let first = |s: &str| s.trim().chars().next().map(|c| c.to_ascii_uppercase());
    let trailing = value
        .trim_end()
        .chars()
        .last()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_uppercase());
    let south_or_west = matches!(reference.and_then(first), Some('S') | Some('W'))
        || matches!(trailing, Some('S') | Some('W'));
    let negative = south_or_west || value.trim_start().starts_with('-');
    Some(if negative { -magnitude } else { magnitude })
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct MediaItem {
    #[serde(deserialize_with = "deserialize_id")]
    pub id: u64,
    #[serde(default)]
    pub name: Option<String>,
    /// The API returns this as `folder` (number) even when we ask for `folderid`.
    #[serde(
        default,
        alias = "folder",
        deserialize_with = "deserialize_optional_id"
    )]
    pub folderid: Option<u64>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub url: Option<String>,
    /// When the file last changed in the cloud, in Unix milliseconds: its
    /// upload, or a later rename or move (checked live). Sent even when not
    /// asked for (asking for it is rejected).
    #[serde(default, deserialize_with = "deserialize_optional_timestamp")]
    pub date: Option<u64>,
    /// When the file was added to the account, in Unix milliseconds: a
    /// rename doesn't change it (checked live). It is what the web's
    /// gallery sorts by in its "added date" view.
    /// Read leniently: a field the CLI only sorts and shows by mustn't
    /// break a listing if it ever comes in another form.
    #[serde(default, deserialize_with = "deserialize_lenient_timestamp")]
    pub uploaded: Option<u64>,
    /// When the file itself was created (for a photo, when it was taken),
    /// in Unix milliseconds.
    #[serde(default, deserialize_with = "deserialize_optional_timestamp")]
    pub creationdate: Option<u64>,
    /// The local file's modification date sent when it was uploaded, in
    /// Unix milliseconds (0 for one before 1970). Unlike `creationdate`,
    /// which O2 replaces with a photo's EXIF date, it is kept as sent
    /// (checked live), so it is the date to give a downloaded file.
    #[serde(default, deserialize_with = "deserialize_optional_timestamp")]
    pub modificationdate: Option<u64>,
}

impl MediaItem {
    #[cfg(test)]
    fn to_cached(&self) -> crate::cache::CachedItem {
        crate::cache::CachedItem {
            id: self.id,
            name: self.name.clone(),
            folderid: self.folderid,
            size: self.size,
            date: self.date,
            uploaded: self.uploaded,
            creationdate: self.creationdate,
            modificationdate: self.modificationdate,
        }
    }

    /// A file from the cache. It has no download URL (they expire), so
    /// downloads ask for one.
    pub fn from_cached(item: &crate::cache::CachedItem) -> Self {
        MediaItem {
            id: item.id,
            name: item.name.clone(),
            folderid: item.folderid,
            size: item.size,
            url: None,
            date: item.date,
            uploaded: item.uploaded,
            creationdate: item.creationdate,
            modificationdate: item.modificationdate,
        }
    }
}

/// Each item of a JSON list as both a `MediaItem` and its `MediaDetails`.
fn detailed_items(
    list: Option<&serde_json::Value>,
) -> Result<Vec<(MediaItem, MediaDetails)>, O2Error> {
    let Some(serde_json::Value::Array(items)) = list else {
        return Ok(Vec::new());
    };
    items
        .iter()
        .map(|item| {
            let media = MediaItem::deserialize(item)
                .map_err(|e| O2Error::Parse(format!("Unexpected media item: {}", e)))?;
            let details = MediaDetails::deserialize(item).unwrap_or_default();
            Ok((media, details))
        })
        .collect()
}

/// Unix-millisecond timestamp. O2 sends negative values for some old
/// media; read those as unknown instead of failing the whole listing.
fn deserialize_optional_timestamp<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<i64>::deserialize(deserializer)?.and_then(|ms| u64::try_from(ms).ok()))
}

/// A Unix-ms timestamp as a number or a numeric string; anything else
/// (or a negative one) is `None` rather than an error.
fn deserialize_lenient_timestamp<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(deserializer)?;
    Ok(match v {
        serde_json::Value::Number(n) => n
            .as_u64()
            .or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64)),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

fn deserialize_optional_id<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de;
    struct OptionalIdVisitor;
    impl de::Visitor<'_> for OptionalIdVisitor {
        type Value = Option<u64>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a number or string id, or null")
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Option<u64>, E> {
            Ok(Some(v))
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Option<u64>, E> {
            v.parse().map(Some).map_err(de::Error::custom)
        }
        // `null` as JSON sends it (`deserialize_any` calls this, not
        // `visit_none`).
        fn visit_unit<E: de::Error>(self) -> Result<Option<u64>, E> {
            Ok(None)
        }
        fn visit_none<E: de::Error>(self) -> Result<Option<u64>, E> {
            Ok(None)
        }
    }
    deserializer.deserialize_any(OptionalIdVisitor)
}

fn deserialize_id<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de;
    struct IdVisitor;
    impl de::Visitor<'_> for IdVisitor {
        type Value = u64;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a number or string representing an id")
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<u64, E> {
            Ok(v)
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<u64, E> {
            v.parse().map_err(de::Error::custom)
        }
        fn visit_none<E: de::Error>(self) -> Result<u64, E> {
            Ok(0) // field was absent → default
        }
    }
    deserializer.deserialize_any(IdVisitor)
}

// -- Upload ------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct UploadMeta {
    pub contenttype: String,
    pub creationdate: String,
    pub folderid: u64,
    pub modificationdate: String,
    pub name: String,
    pub size: u64,
}

/// A newly created public link (folder link or file set).
#[derive(Debug, Deserialize)]
pub struct SharedLink {
    #[serde(deserialize_with = "deserialize_id")]
    pub id: u64,
    pub url: String,
}

/// A public link to files, as listed by `/sapi/media/set?action=list-media-sets`.
#[derive(Debug, Deserialize)]
pub struct FileLink {
    #[serde(deserialize_with = "deserialize_id")]
    pub id: u64,
    #[serde(default)]
    pub url: String,
    /// When it was made, in milliseconds.
    #[serde(default, deserialize_with = "deserialize_lenient_timestamp")]
    pub creationdate: Option<u64>,
    #[serde(default)]
    pub numberofmedia: Option<u64>,
    #[serde(default)]
    pub cover: Option<FileLinkCover>,
}

/// The file a link to files shows first.
#[derive(Debug, Deserialize)]
pub struct FileLinkCover {
    /// None when its file is gone.
    #[serde(default, deserialize_with = "deserialize_optional_id")]
    pub id: Option<u64>,
    #[serde(default)]
    pub name: Option<String>,
}

/// A public folder link, as listed by `/sapi/link?action=get`.
#[derive(Debug, Deserialize)]
pub struct PublicLink {
    #[serde(deserialize_with = "deserialize_id")]
    pub id: u64,
    #[serde(default, deserialize_with = "deserialize_optional_id")]
    pub folderid: Option<u64>,
    #[serde(default)]
    pub foldername: Option<String>,
    pub url: String,
    #[serde(default)]
    pub usages: Option<u64>,
}

/// Parse a JSON response body, naming `what` in the error.
fn parse_json<T: serde::de::DeserializeOwned>(raw: &str, what: &str) -> Result<T, O2Error> {
    serde_json::from_str(raw).map_err(|e| {
        O2Error::Parse(format!(
            "Failed to parse {}: {} — body: {}",
            what,
            e,
            // Media bodies carry signed links (`k=`): never in an error.
            crate::redact::text(truncate_utf8(raw, 300))
        ))
    })
}

/// Response to an upload: `{"success": "...", "id": "1539028003", ...}`.
#[derive(Debug, Deserialize)]
struct UploadResponse {
    #[serde(deserialize_with = "deserialize_id")]
    id: u64,
}

#[cfg(test)]
mod tests {
    use crate::service::Service;

    #[test]
    fn oidc_authorize_url_is_built_per_service() {
        let params = |url: &str| -> std::collections::HashMap<String, String> {
            url::Url::parse(url)
                .unwrap()
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        };

        // O2: its own endpoint, PKCE and a nonce, and a verifier to keep.
        let (url, verifier, state) =
            super::oidc_authorize_url_for(Service::O2, "the-client").unwrap();
        assert!(url.starts_with(Service::O2.oidc_authorize_url()));
        let q = params(&url);
        assert_eq!(q["client_id"], "the-client");
        assert_eq!(q["redirect_uri"], Service::O2.oidc_redirect_uri());
        assert_eq!(q["scope"], "openid");
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["access_type"], "offline");
        assert_eq!(q["acr_values"], "2");
        assert_eq!(q["code_challenge_method"], "S256");
        assert!(q.contains_key("code_challenge") && q.contains_key("nonce"));
        assert_eq!(q["state"], state);
        assert_eq!(verifier.len(), 43); // base64url of 32 bytes, no padding

        // Movistar: its own endpoint, and the same PKCE + nonce (its
        // authorize endpoint requires PKCE, confirmed live).
        let (url, verifier, _) =
            super::oidc_authorize_url_for(Service::Movistar, "the-client").unwrap();
        assert!(url.starts_with(Service::Movistar.oidc_authorize_url()));
        let q = params(&url);
        assert_eq!(q["redirect_uri"], Service::Movistar.oidc_redirect_uri());
        assert_eq!(q["acr_values"], "2");
        assert_eq!(q["code_challenge_method"], "S256");
        assert!(q.contains_key("code_challenge") && q.contains_key("nonce"));
        assert_eq!(verifier.len(), 43);
    }

    #[test]
    fn test_ascii_json() {
        let json = serde_json::json!({ "data": { "id": 5, "name": "ma\u{f1}ana \"\u{e9}\" \u{1F600}.txt" } })
            .to_string();
        let sent = super::ascii_json(&json);
        assert!(sent.is_ascii());
        assert!(sent.contains("\\u00f1"));
        assert!(sent.contains("\\ud83d\\ude00"));
        // The same JSON to whoever reads it.
        let back: serde_json::Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(back.to_string(), json);
        assert_eq!(super::ascii_json("{\"a\":1}"), "{\"a\":1}");
    }

    #[test]
    fn test_may_have_landed() {
        let api = O2Error::api("x");
        let stalled = O2Error::Stalled("x".into());
        // Sent whole: a gateway giving up, a 2xx that couldn't be read, a
        // connection that died waiting for the answer.
        for status in [502, 503, 504, 200, 201] {
            assert!(may_have_landed(Some(status), true, &api), "{status}");
        }
        assert!(may_have_landed(None, true, &stalled));
        // Refused, or not sent whole: no.
        assert!(!may_have_landed(Some(503), false, &api));
        for status in [400, 401, 403, 413, 500] {
            assert!(!may_have_landed(Some(status), true, &api), "{status}");
        }
        assert!(!may_have_landed(Some(504), false, &api));
        assert!(!may_have_landed(None, false, &stalled));
        assert!(!may_have_landed(None, true, &api));
        assert!(!may_have_landed(None, true, &O2Error::SessionExpired));
    }

    #[test]
    fn test_trash_page() {
        assert_eq!(
            trash_page_body(None),
            serde_json::json!({"data": {"max-page-size": 200}})
        );
        assert_eq!(
            trash_page_body(Some("c1")),
            serde_json::json!({"data": {"cursor": "c1"}})
        );
        // As O2 Cloud answers (live, 2026-12-01), plus odd entries.
        let raw = r#"{"data":{"entries":[
            {"type":"folder","name":"o2t","id":38104007,"date":1796128384010},
            {"type":"media","name":"c.bin","id":"1625531656","date":1796128398430,
             "origin":"omh","size":5000,"mediatype":"file","metadata":{}},
            {"type":"folder","id":5,"date":1},
            {"type":"album","name":"x","id":6},
            {"type":"media","name":"no id"},
            {"type":"folder","name":"zero","id":0}
        ],"cursor":"next"},"responsetime":1}"#;
        let (items, cursor) = parse_trash_page(raw).unwrap();
        assert_eq!(cursor.as_deref(), Some("next"));
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].kind, TrashKind::Folder);
        assert_eq!((items[0].id, items[0].name.as_str()), (38104007, "o2t"));
        assert_eq!(items[0].size, None);
        assert_eq!(items[1].kind, TrashKind::File);
        assert_eq!(items[1].id, 1625531656);
        assert_eq!(items[1].size, Some(5000));
        assert_eq!(items[1].mediatype.as_deref(), Some("file"));
        assert_eq!(items[1].deleted_ms, Some(1796128398430));
        assert_eq!(items[1].origin.as_deref(), Some("omh"));
        // A folder with no name keeps an empty one.
        assert_eq!(items[2].name, "");
        assert_eq!(items[3].kind, TrashKind::Unknown("album".into()));
        // The last page has no cursor (or an empty one).
        for raw in [
            r#"{"data":{"entries":[]}}"#,
            r#"{"data":{"entries":[],"cursor":""}}"#,
            r#"{"data":{}}"#,
        ] {
            assert_eq!(parse_trash_page(raw).unwrap(), (vec![], None));
        }
        // Not a listing: an error, not an empty trash.
        for raw in [
            "<html>",
            r#"{"success":"ok"}"#,
            r#"{"data":[]}"#,
            r#"{"data":{"entries":{}}}"#,
        ] {
            assert!(parse_trash_page(raw).is_err(), "{raw}");
        }
    }

    fn trashed(id: u64, kind: TrashKind, mediatype: Option<&str>) -> TrashItem {
        TrashItem {
            id,
            kind,
            name: String::new(),
            mediatype: mediatype.map(str::to_string),
            size: None,
            deleted_ms: None,
            origin: None,
        }
    }

    #[test]
    fn test_restore_files_body() {
        let a = trashed(1, TrashKind::File, Some("picture"));
        let b = trashed(2, TrashKind::File, Some("file"));
        let c = trashed(3, TrashKind::File, Some("picture"));
        let d = trashed(4, TrashKind::File, Some("video"));
        let e = trashed(5, TrashKind::File, Some("audio"));
        assert_eq!(
            restore_files_body(&[&a, &b, &c, &d, &e]).unwrap(),
            serde_json::json!({"data": {
                "pictures": [1, 3], "files": [2], "videos": [4], "audios": [5]
            }})
        );
        assert!(restore_files_body(&[]).is_err());
        let folder = trashed(6, TrashKind::Folder, None);
        assert!(restore_files_body(&[&a, &folder]).is_err());
        // A folder never goes with the files, whatever it says it is.
        let folder = trashed(6, TrashKind::Folder, Some("file"));
        assert!(restore_files_body(&[&folder]).is_err());
        let odd = trashed(7, TrashKind::File, Some("document"));
        assert!(restore_files_body(&[&a, &odd]).is_err());
        let none = trashed(8, TrashKind::File, None);
        assert!(restore_files_body(&[&none]).is_err());
        let zero = trashed(0, TrashKind::File, Some("file"));
        assert!(restore_files_body(&[&zero]).is_err());
    }

    #[test]
    fn test_purge_request() {
        let f1 = trashed(1, TrashKind::File, Some("file"));
        let f2 = trashed(2, TrashKind::File, Some("picture"));
        let d1 = trashed(10, TrashKind::Folder, None);
        let d2 = trashed(11, TrashKind::Folder, None);
        assert_eq!(
            purge_request(&[&f1, &f2]).unwrap(),
            ("media", serde_json::json!({"data": {"ids": [1, 2]}}))
        );
        assert_eq!(
            purge_request(&[&d1, &d2]).unwrap(),
            (
                "media/folder",
                serde_json::json!({"data": {"folders": [10, 11]}})
            )
        );
        // Never an empty list (the server would take it), a mix, ID 0 or
        // something unknown.
        assert!(purge_request(&[]).is_err());
        assert!(purge_request(&[&f1, &d1]).is_err());
        assert!(purge_request(&[&d1, &f1]).is_err());
        let zero = trashed(0, TrashKind::Folder, None);
        assert!(purge_request(&[&d1, &zero]).is_err());
        assert!(purge_request(&[&zero]).is_err());
        let odd = trashed(5, TrashKind::Unknown("album".into()), None);
        assert!(purge_request(&[&odd]).is_err());
    }

    #[test]
    fn test_parse_limits() {
        let want = Limits {
            trash_expiry_minutes: Some(86400),
            folder_move_items: Some(1000),
            folder_delete_items: Some(900),
            max_upload_mb: Some(4096),
        };
        // As O2 Cloud answers: flat, strings.
        let raw = r#"{"sapiversion":"31","trash.cleanup.items-expire-time-in-minutes":"86400",
            "folders.move-updates-limit":"1000","folders.softdelete-updates-limit":"900",
            "sapi.upload.max-size-in-mb":"4096"}"#;
        assert_eq!(parse_limits(raw).unwrap(), want);
        // Under `data`, as numbers.
        let raw = r#"{"data":{"trash.cleanup.items-expire-time-in-minutes":86400,
            "folders.move-updates-limit":1000,"folders.softdelete-updates-limit":900,
            "sapi.upload.max-size-in-mb":4096}}"#;
        assert_eq!(parse_limits(raw).unwrap(), want);
        assert_eq!(
            parse_limits(r#"{"folders.move-updates-limit":"many"}"#).unwrap(),
            Limits::default()
        );
        assert_eq!(
            parse_limits(r#"{"trash.cleanup.items-expire-time-in-minutes":"0"}"#).unwrap(),
            Limits::default()
        );
        assert!(parse_limits("nope").is_err());
    }

    #[test]
    fn test_folder_limit_hints() {
        let h = limit_hint(&sapi("FOL-1035"));
        assert!(h.contains("trash") && h.contains("10000"), "{h}");
        assert!(limit_hint(&sapi("FOL-1036")).contains("1,000"));
        assert_eq!(limit_hint(&sapi("FOL-1000")), "");
    }

    #[test]
    fn test_gps_degrees() {
        let r = |s: &'static str| Some(s);
        let close = |a: Option<f64>, b: f64| (a.unwrap() - b).abs() < 1e-6;
        assert!(close(
            gps_degrees("40° 25' 1.20\" N", r("N")),
            40.0 + 25.0 / 60.0 + 1.2 / 3600.0
        ));
        // O2 writes the west both as a minus sign and as W: west once.
        assert!(close(
            gps_degrees("-3° 42' 3.00\" W", r("W")),
            -(3.0 + 42.0 / 60.0 + 3.0 / 3600.0)
        ));
        assert!(close(
            gps_degrees("3° 42' 3.00\" W", r("W")),
            -(3.0 + 42.0 / 60.0 + 3.0 / 3600.0)
        ));
        assert!(close(
            gps_degrees("-3° 42' 3.00\"", None),
            -(3.0 + 42.0 / 60.0 + 3.0 / 3600.0)
        ));
        assert!(close(
            gps_degrees("33° 52' 4.0\" S", None),
            -(33.0 + 52.0 / 60.0 + 4.0 / 3600.0)
        ));
        assert!(close(gps_degrees("12.5", None), 12.5));
        assert_eq!(gps_degrees("", None), None);
        assert_eq!(gps_degrees("N", r("N")), None);
        // Not O2's format: no location rather than a wrong one.
        assert_eq!(gps_degrees("3,7038", None), None);
        assert_eq!(gps_degrees("40/1 25/1 12/10", None), None);
        assert_eq!(gps_degrees("40° 61' 0\" N", None), None);
        assert_eq!(gps_degrees("1 2 3 4", None), None);
        assert_eq!(gps_degrees("1.5e2", None), None);
        // East, written in the value as O2 does: not an exponent.
        assert!(close(gps_degrees("2° 10' 12.00\" E", Some("E")), 2.17));
        // A spelled-out or lowercase hemisphere.
        assert!(close(gps_degrees("3° 30' 0\"", Some("West")), -3.5));
        assert!(close(gps_degrees("3° 30' 0\" w", None), -3.5));
    }

    #[test]
    fn test_media_details() {
        let item = serde_json::json!({
            "id": "77", "name": "a.jpg", "mediatype": "picture",
            "exif": {"GPS Latitude": "40° 25' 1.20\" N", "GPS Latitude Ref": "N",
                     "GPS Longitude": "-3° 42' 3.00\" W", "GPS Longitude Ref": "W", "Model": "x"},
            "thumbnails": [
                {"w": 1440, "h": 1080, "size": "504", "url": "/sapi/download/picture?action=get&k=big"},
                {"w": 320, "h": 240, "size": "176", "url": "/sapi/download/picture?action=get&k=small"}
            ]
        });
        let items = detailed_items(Some(&serde_json::json!([item]))).unwrap();
        let (media, details) = &items[0];
        assert_eq!(
            (media.id, details.mediatype.as_deref()),
            (77, Some("picture"))
        );
        let (lat, lon) = details.location().unwrap();
        assert!(lat > 40.4 && lat < 40.5 && lon < -3.6 && lon > -3.8);
        let (small, big) = details.thumbnail_and_preview();
        assert!(small.unwrap().absolute_url().ends_with("k=small"));
        assert_eq!(
            big.unwrap().absolute_url(),
            format!("{}/sapi/download/picture?action=get&k=big", base_url())
        );
        // No GPS, or 0,0 (a camera without a fix): no location.
        let none: MediaDetails = serde_json::from_value(serde_json::json!({
            "exif": {"GPS Latitude": "0° 0' 0\" N", "GPS Longitude": "0° 0' 0\" E"}
        }))
        .unwrap();
        assert_eq!(none.location(), None);
        assert_eq!(MediaDetails::default().location(), None);
        // A song's duration, from the JSON string O2 sends.
        let song: MediaDetails = serde_json::from_value(serde_json::json!({
            "mediatype": "audio",
            "metadata": "{\"duration\":\"185000\",\"codecname\":\"mp3\"}"
        }))
        .unwrap();
        assert_eq!(song.duration(), Some(185.0));
        assert_eq!(song.tag("artist"), None);
        assert_eq!(song.track(), None);
        // Its tags, as O2 sends them for a tagged MP3.
        let tagged: MediaDetails = serde_json::from_value(serde_json::json!({
            "mediatype": "audio",
            "metadata": "{\"duration\":\"3000\",\"artist\":\"Artista Prueba\",\"album\":\"Álbum Prueba\",\"genre\":\"Rock\",\"codecname\":\"mp3\",\"track_number\":\"7/12\",\"formatname\":\"mp3\",\"bitrate\":\"128000\",\"title\":\"  \"}"
        }))
        .unwrap();
        assert_eq!(tagged.tag("album").as_deref(), Some("Álbum Prueba"));
        assert_eq!(tagged.tag("artist").as_deref(), Some("Artista Prueba"));
        assert_eq!(tagged.tag("title"), None);
        assert_eq!(tagged.track(), Some(7));
        assert_eq!(tagged.duration(), Some(3.0));
        // Odd fields don't blank the rest: a number in the EXIF data, sizes
        // as strings, a thumbnail without a URL.
        let odd = serde_json::json!({
            "id": "5", "mediatype": "picture",
            "exif": {"Exif Image Width": 4032, "GPS Latitude": "1° 0' 0\" N", "GPS Longitude": "2° 0' 0\" E"},
            "thumbnails": [{"w": "320", "h": "240", "url": "/t"}, {"w": 1}]
        });
        let items = detailed_items(Some(&serde_json::json!([odd]))).unwrap();
        let details = &items[0].1;
        assert_eq!(details.mediatype.as_deref(), Some("picture"));
        assert_eq!(details.location(), Some((1.0, 2.0)));
        assert_eq!(details.thumbnails.len(), 1);
        assert_eq!(details.thumbnails[0].w, 320);
        // URLs: relative, absolute and without a slash.
        assert_eq!(
            absolute_url("/sapi/x?k=1"),
            format!("{}/sapi/x?k=1", base_url())
        );
        assert_eq!(
            absolute_url("https://other.example/a"),
            "https://other.example/a"
        );
        assert_eq!(absolute_url("sapi/x"), format!("{}/sapi/x", base_url()));
        // An item that isn't one: an error, not a panic.
        assert!(detailed_items(Some(&serde_json::json!([{"name": "x"}]))).is_err());
        assert!(detailed_items(None).unwrap().is_empty());
    }

    use super::*;

    #[test]
    fn test_folder_without_name() {
        // As O2 Cloud lists a folder created as `😀`: no `name` at all.
        let body = r#"{"data":{"folders":[
            {"name":"/","id":1,"status":"N"},
            {"id":7,"status":"N","parentid":1},
            {"name":"Fotos","id":8,"parentid":1}
        ]}}"#;
        let folders = parse_folders(reqwest::StatusCode::OK, body).unwrap();
        assert_eq!(folders.len(), 3);
        assert_eq!((folders[1].id, folders[1].name.as_str()), (7, ""));
        // Such a name is refused before it is made.
        assert!(folder_name_problem("😀").is_some());
        assert!(folder_name_problem("😀🎉 ").is_some());
        assert_eq!(folder_name_problem("Viaje 😀"), None);
        assert_eq!(folder_name_problem("☃"), None);
        // Quotes O2 Cloud takes off, with nothing inside (checked live:
        // a file named `""` fails to upload).
        assert!(folder_name_problem("\"\"").is_some());
        assert!(folder_name_problem("'' ").is_none());
        assert_eq!(folder_name_problem("\"d1\""), None);
        assert!(file_name_problem("\"\"").is_some());
        assert!(file_name_problem("''").is_some());
        assert!(file_name_problem("\".jpg\"").is_some());
        assert!(file_name_problem("\".\"").is_some());
        assert_eq!(file_name_problem("\"a.jpg\""), None);
        assert_eq!(file_name_problem("a."), None);
        assert_eq!(file_name_problem("\""), None);
        // Uploads: a name ending in .tmp, any case; not one with it inside.
        assert!(upload_name_problem("notes.tmp").is_some());
        assert!(upload_name_problem("NOTES.TMP").is_some());
        assert_eq!(upload_name_problem("notes.tmp.txt"), None);
        assert_eq!(file_name_problem("notes.tmp"), None);
    }

    #[test]
    fn test_no_session_error() {
        // The server failing: try again later, not "log in again".
        for status in [500, 502, 503, 429] {
            let e = no_session_error(status, "text/html", "", &[], "<html>busy</html>");
            assert_eq!(e.exit_code(), 7, "{status}");
            assert!(e.retryable());
        }
        // Refused: the stored token no longer works.
        let e = no_session_error(401, "application/json", "", &[], "{}");
        assert!(matches!(e, O2Error::Auth(_)));
        assert_eq!(e.exit_code(), 4);
        // A 200 without the session's keys is refused too.
        assert_eq!(no_session_error(200, "", "", &[], "{}").exit_code(), 4);
    }

    #[test]
    fn test_bwlimit_never_looks_stalled() {
        // The slowest --bwlimit, shared by the most parallel transfers
        // (-j 8), still moves each one's chunk well within the stall time.
        let per_chunk = 8.0 * crate::throttle::CHUNK as f64 / crate::throttle::MIN_RATE as f64;
        assert!(
            per_chunk * 2.0 < STALL_TIMEOUT.as_secs_f64(),
            "{per_chunk} s a chunk"
        );
    }

    #[tokio::test]
    async fn test_watched_gives_up_a_dead_transfer() {
        let ms = Duration::from_millis;
        // Nothing moves: given up after the stall time, as a network
        // error worth retrying.
        let progress = Progress::new();
        let t = std::time::Instant::now();
        let err = watched(
            std::future::pending::<Result<(), O2Error>>(),
            "upload",
            &progress,
            ms(100),
            ms(10_000),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, O2Error::Stalled(_)));
        assert_eq!((err.exit_code(), err.code()), (7, "network"));
        assert!(err.retryable());
        assert!(t.elapsed() < ms(2_000), "{:?}", t.elapsed());

        // Slow but moving: never given up, however long it takes.
        let progress = Progress::new();
        let moving = progress.clone();
        let ticker = tokio::spawn(async move {
            for _ in 0..20 {
                tokio::time::sleep(ms(25)).await;
                moving.touch();
            }
        });
        let slow = async {
            tokio::time::sleep(ms(400)).await;
            Ok::<_, O2Error>(7)
        };
        assert_eq!(
            watched(slow, "upload", &progress, ms(100), ms(100))
                .await
                .unwrap(),
            7
        );
        ticker.await.unwrap();

        // All sent: the server gets the (longer) answer time to reply.
        let progress = Progress::new();
        progress.finish();
        let answer = async {
            tokio::time::sleep(ms(300)).await;
            Ok::<_, O2Error>(())
        };
        assert!(watched(answer, "upload", &progress, ms(50), ms(2_000))
            .await
            .is_ok());
        let progress = Progress::new();
        progress.finish();
        let never = std::future::pending::<Result<(), O2Error>>();
        assert!(watched(never, "upload", &progress, ms(50), ms(200))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn test_stream_to_file_gives_up_a_dead_download() {
        use futures_util::StreamExt;
        let dir = std::env::temp_dir().join(format!("o2cli-stall-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.bin");
        let chunks = || {
            futures_util::stream::iter(vec![Ok::<_, O2Error>(b"abc".to_vec()), Ok(b"def".to_vec())])
        };
        // A whole download.
        let mut file = tokio::fs::File::create(&path).await.unwrap();
        let n = O2Client::stream_to_file(chunks(), &mut file, &path, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!((n, std::fs::read(&path).unwrap()), (6, b"abcdef".to_vec()));
        // Two chunks, then the connection goes silent: given up, with
        // what arrived kept on disk to resume from.
        let mut file = tokio::fs::File::create(&path).await.unwrap();
        let dead = chunks().chain(futures_util::stream::pending());
        let err = O2Client::stream_to_file(dead, &mut file, &path, Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(matches!(err, O2Error::Stalled(_)), "{err}");
        drop(file);
        assert_eq!(std::fs::read(&path).unwrap(), b"abcdef");
        // `within`: a request that never answers.
        let err = within(
            Duration::from_millis(50),
            "download",
            std::future::pending::<Result<(), O2Error>>(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("download stalled"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_generate_device_id_matches_web_format() {
        let a = generate_device_id();
        let b = generate_device_id();
        let hex = a.strip_prefix("web-").expect("web- prefix");
        assert_eq!(hex.len(), 32, "{a}");
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit()), "{a}");
        assert_ne!(a, b);
    }

    #[test]
    fn test_set_cookie_value() {
        let mut headers = reqwest::header::HeaderMap::new();
        for v in [
            "JSESSIONID=abc.node1; Max-Age=86400; Domain=cloud.o2online.es; Path=/; Secure; HttpOnly",
            "validationKey=0123456789abcdef; Path=/; Secure",
        ] {
            headers.append(header::SET_COOKIE, v.parse().unwrap());
        }
        assert_eq!(
            set_cookie_value(&headers, "JSESSIONID").as_deref(),
            Some("abc.node1")
        );
        assert_eq!(
            set_cookie_value(&headers, "validationKey").as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(set_cookie_value(&headers, "validationkey"), None);
    }

    #[test]
    fn test_parse_share_and_link_responses() {
        // Shapes from captured web traffic (tokens shortened).
        let folder: RawResponse<SharedLink> = parse_json(
            r#"{"data":{"id":133707,"success":"Public link created successfully","url":"https://cloud.o2online.es/share/f/abc"},"responsetime":1}"#,
            "t",
        )
        .unwrap();
        assert_eq!(folder.data.id, 133707);
        assert_eq!(folder.data.url, "https://cloud.o2online.es/share/f/abc");

        let set: SharedLink = parse_json(
            r#"{"success":"Media set saved successfully","id":"5282331","url":"https://cloud.o2online.es/share/xyz","responsetime":1}"#,
            "t",
        )
        .unwrap();
        assert_eq!(set.id, 5282331);

        let link: PublicLink = serde_json::from_str(
            r#"{"owner":{"userid":"u"},"id":133708,"name":"CSVs","allowchanges":false,"usages":0,"password":false,"folderid":35559600,"subfolderaccess":true,"foldername":"CSVs","url":"https://cloud.o2online.es/share/f/abc"}"#,
        )
        .unwrap();
        assert_eq!(link.folderid, Some(35559600));
        assert_eq!(link.usages, Some(0));
    }

    #[test]
    fn test_media_item_negative_timestamp_is_unknown() {
        // Some old phone videos come back with a creation date before 1970.
        let item: MediaItem = serde_json::from_str(
            r#"{"id":"100","name":"VIDEO0001.3gp","date":1700000000000,"creationdate":-777523141000}"#,
        )
        .unwrap();
        assert_eq!(item.creationdate, None);
        assert_eq!(item.date, Some(1700000000000));

        let item: MediaItem =
            serde_json::from_str(r#"{"id":1,"date":null,"creationdate":0}"#).unwrap();
        assert_eq!(item.date, None);
        assert_eq!(item.creationdate, Some(0));

        let item: MediaItem = serde_json::from_str(r#"{"id":1}"#).unwrap();
        assert_eq!(item.date, None);
        assert_eq!(item.creationdate, None);
    }

    #[test]
    fn test_upload_stall_hint() {
        use crate::service::Service;
        let stall = || stalled("upload", Duration::from_secs(120));
        let hinted = upload_stall_hint(stall(), Service::Movistar, false).to_string();
        assert!(hinted.contains("limits the size"), "{hinted}");
        // O2 Cloud, or once all of it was sent: as it was.
        assert_eq!(
            upload_stall_hint(stall(), Service::O2, false).to_string(),
            stall().to_string()
        );
        assert_eq!(
            upload_stall_hint(stall(), Service::Movistar, true).to_string(),
            stall().to_string()
        );
        // Still a network failure, worth retrying.
        assert_eq!(
            upload_stall_hint(stall(), Service::Movistar, false).code(),
            "network"
        );
    }

    #[test]
    fn test_rejection_hint() {
        assert!(rejection_hint(&sapi("MED-1050"), "a.jpg").contains("checks the content"));
        assert!(rejection_hint(&sapi("MED-1000"), "a.jpg").contains("damaged"));
        // A name the server refuses, not a damaged file.
        let tmp = rejection_hint(&sapi("MED-1000"), "notes.TMP");
        assert!(
            tmp.contains("ends in .tmp") && !tmp.contains("damaged"),
            "{tmp}"
        );
        assert!(rejection_hint(&sapi("COM-1011"), ".bashrc").contains("starts with a dot"));
        assert_eq!(rejection_hint(&sapi("COM-1011"), "a.txt"), "");
        assert!(rejection_hint(&sapi("MED-1048"), "big.mov").contains("limits the size"));
        assert_eq!(rejection_hint(&sapi("MED-1004"), "a.jpg"), "");
    }

    #[test]
    fn test_parse_changes() {
        // Shape of a real response (IDs shortened)
        let raw = r#"{"requesttime":1795046518451,"responsetime":1795046518813,"data":{
            "picture":{"U":[11,12],"D":[13]},"video":{"D":[14]},"file":{"N":[15],"U":["16"]},
            "folder":{"N":[1],"D":[2,3]},"label":{"N":[4],"U":[5],"D":[6]},"tag":{"U":[7]},
            "mediaset":{"U":[8]},"changes":[{"type":"profile"},{"type":"feature"}]}}"#;
        let c = parse_changes(raw).unwrap();
        assert_eq!(c.requesttime, 1795046518451);
        let mut changed = c.changed.clone();
        changed.sort_unstable();
        assert_eq!(changed, [11, 12, 15, 16]);
        let mut deleted = c.deleted.clone();
        deleted.sort_unstable();
        assert_eq!(deleted, [13, 14]);
        assert_eq!(c.unknown, None);

        // Nothing changed: no `data` at all
        let c = parse_changes(r#"{"requesttime":5,"responsetime":6}"#).unwrap();
        assert_eq!((c.requesttime, c.changed.len(), c.deleted.len()), (5, 0, 0));

        // Public links (a share made or removed) aren't files.
        let c = parse_changes(r#"{"requesttime":5,"data":{"link":{"N":[1],"D":[2]}}}"#).unwrap();
        assert_eq!((c.unknown, c.changed.len(), c.deleted.len()), (None, 0, 0));

        // A kind or operation it doesn't know is reported, not ignored
        let c = parse_changes(r#"{"requesttime":5,"data":{"ebook":{"U":[1]}}}"#).unwrap();
        assert_eq!(c.unknown.as_deref(), Some("ebook"));
        let c = parse_changes(r#"{"requesttime":5,"data":{"file":{"X":[1]}}}"#).unwrap();
        assert_eq!(c.unknown.as_deref(), Some("file:X"));

        assert!(parse_changes(r#"{"data":{}}"#).is_err());
        assert!(parse_changes("<html>").is_err());
    }

    #[test]
    fn test_media_item_cache_round_trip() {
        let item: MediaItem = serde_json::from_str(
            r#"{"id":"7","name":"a.jpg","folder":3,"size":10,"url":"https://x/y",
                "date":1700000000000,"creationdate":1600000000000,"etag":"e",
                "uploaded":1650000000000}"#,
        )
        .unwrap();
        assert_eq!(item.uploaded, Some(1650000000000));
        // Another form never breaks the listing.
        for (raw, want) in [
            (r#""1650000000000""#, Some(1650000000000)),
            ("1.65e12", Some(1650000000000)),
            ("-5", None),
            ("null", None),
            (r#""soon""#, None),
            ("[1]", None),
            ("{}", None),
        ] {
            let m: MediaItem =
                serde_json::from_str(&format!(r#"{{"id":1,"uploaded":{raw}}}"#)).unwrap();
            assert_eq!(m.uploaded, want, "{raw}");
        }
        let cached = item.to_cached();
        let json = serde_json::to_string(&cached).unwrap();
        let back = MediaItem::from_cached(&serde_json::from_str(&json).unwrap());
        assert_eq!(
            (back.id, back.name.as_deref(), back.folderid, back.size),
            (7, Some("a.jpg"), Some(3), Some(10))
        );
        assert_eq!(
            (back.date, back.creationdate, back.uploaded),
            (item.date, item.creationdate, Some(1650000000000))
        );
        // Download URLs expire, so they aren't cached
        assert_eq!(back.url, None);
    }

    #[test]
    fn test_media_kind() {
        assert_eq!(media_kind("song.MP3"), "audio");
        assert_eq!(media_kind("clip.mp4"), "video");
        assert_eq!(media_kind("IMG_0001.JPG"), "picture");
        assert_eq!(media_kind("movie.mkv"), "file");
        assert_eq!(media_kind("notes.pdf"), "file");
        assert_eq!(media_kind("README"), "file");
    }

    #[test]
    fn test_busy_and_creates() {
        let client = reqwest::Client::new();
        let req = |action: &str| {
            client
                .post("https://example.com/sapi/x")
                .query(&[("action", action)])
                .build()
                .unwrap()
        };
        assert!(creates_something(&req("save")));
        assert!(creates_something(&req("copy")));
        assert!(!creates_something(&req("get")));
        assert!(!creates_something(&req("softdelete")));
        // Reads: safe to ask again after a server error.
        for action in ["get", "get-storage-space", "list-media-sets"] {
            assert!(only_reads(&req(action)), "{action}");
        }
        for action in ["delete", "save", "softdelete"] {
            assert!(!only_reads(&req(action)), "{action}");
        }

        let (busy, unavailable) = (
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
        );
        assert!(is_busy(busy, true));
        assert!(is_busy(unavailable, false));
        assert!(!is_busy(unavailable, true));
        assert!(!is_busy(reqwest::StatusCode::OK, false));
        let error = reqwest::StatusCode::INTERNAL_SERVER_ERROR;
        assert!(worth_retrying(error, false, true));
        assert!(!worth_retrying(error, false, false));
        assert!(!worth_retrying(reqwest::StatusCode::NOT_FOUND, false, true));
        assert!(worth_retrying(busy, false, false));
    }

    #[test]
    fn test_is_validating() {
        let raw = r#"{"error":{"code":"MED-1017","message":"Media not validated"}}"#;
        // In a 200's error envelope, as in a 4xx's body.
        let sapi = sapi_error(raw).unwrap();
        let err = O2Error::api_sapi(&sapi, format!("Delete failed: {}", sapi));
        assert!(is_validating(&err));
        let err = status_error(
            reqwest::StatusCode::BAD_REQUEST,
            raw,
            "Delete failed".into(),
        );
        assert!(is_validating(&err));
        assert_eq!(err.code(), "api_error");
        // By its code only, not by what its message says.
        assert!(!is_validating(&O2Error::api("Delete failed: (MED-1017)")));
        assert!(!is_validating(&O2Error::api_coded(
            "MED-1022",
            "Delete failed: (MED-1022)"
        )));
        assert!(!is_validating(&O2Error::NotFound("MED-1017".into())));
    }

    #[tokio::test]
    async fn test_retry_while_validating_stops_on_other_errors() {
        let mut calls = 0;
        let result: Result<(), O2Error> = retry_while_validating(|| {
            calls += 1;
            async {
                Err(O2Error::api_coded(
                    "MED-1005",
                    "Update file failed: (MED-1005)",
                ))
            }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }

    /// A SAPI error with `code`.
    fn sapi(code: &str) -> SapiError {
        SapiError {
            code: Some(code.into()),
            text: format!("an error ({code})"),
        }
    }

    #[test]
    fn test_sapi_error() {
        let raw = r#"{"error":{"code":"PAPI-0000","message":"Unknown exception","parameters":[],"cause":""},"responsetime":1784797653007}"#;
        assert_eq!(
            sapi_error(raw).map(|e| e.text).as_deref(),
            Some("Unknown exception (PAPI-0000)")
        );
        let raw = r#"{"error":{"message":"bad","parameters":[{"param":"name"}]}}"#;
        assert_eq!(
            sapi_error(raw).map(|e| e.text).as_deref(),
            Some("bad [params: name]")
        );
        assert_eq!(sapi_error(r#"{"data":{"authorizationurl":"x"}}"#), None);
        assert_eq!(sapi_error("not json"), None);
    }

    #[test]
    fn test_truncate_utf8_short_string_unchanged() {
        assert_eq!(truncate_utf8("hello", 300), "hello");
    }

    #[test]
    fn test_folder_entry_deserialize_numeric_id() {
        let folder: FolderEntry =
            serde_json::from_str(r#"{"id": 42, "name": "docs", "parentid": 1}"#).unwrap();
        assert_eq!(folder.id, 42);
        assert_eq!(folder.parentid, 1);
    }

    #[test]
    fn test_folder_entry_deserialize_string_id() {
        let folder: FolderEntry =
            serde_json::from_str(r#"{"id": "42", "name": "docs", "parentid": "1"}"#).unwrap();
        assert_eq!(folder.id, 42);
        assert_eq!(folder.parentid, 1);
    }

    #[test]
    fn test_media_item_deserialize_folderid_numeric() {
        let item: MediaItem =
            serde_json::from_str(r#"{"id": 100, "name": "a.txt", "folderid": 5, "size": 10}"#)
                .unwrap();
        assert_eq!(item.id, 100);
        assert_eq!(item.folderid, Some(5));
    }

    #[test]
    fn test_media_item_deserialize_folder_alias_as_string() {
        // The server actually returns `folder`, not `folderid`, even
        // though the request asks for the `folderid` field.
        let item: MediaItem =
            serde_json::from_str(r#"{"id": 101, "name": "b.txt", "folder": "7", "size": 20}"#)
                .unwrap();
        assert_eq!(item.folderid, Some(7));
    }

    #[test]
    fn test_media_item_deserialize_folderid_absent() {
        let item: MediaItem = serde_json::from_str(r#"{"id": 102, "name": "c.txt"}"#).unwrap();
        assert_eq!(item.folderid, None);
    }

    #[test]
    fn test_truncate_utf8_does_not_split_multibyte_char() {
        // "á" is 2 bytes in UTF-8 (0xC3 0xA1). Repeating it 200 times gives
        // a 400-byte string where byte offset 300 falls squarely inside a
        // character boundary (300 is even, so it lands mid-character only
        // if the previous naive byte-slice logic was used incorrectly);
        // build a string where the boundary genuinely falls mid-char by
        // prefixing with a single-byte character to shift alignment.
        let s = format!("x{}", "á".repeat(200));
        // Byte 300 in this string must fall inside a 2-byte 'á' sequence.
        assert!(!s.is_char_boundary(300));
        let truncated = truncate_utf8(&s, 300);
        assert!(s.starts_with(truncated));
        assert!(truncated.len() <= 300);
        // Must not panic and must be valid UTF-8 (guaranteed by &str type).
    }
}
