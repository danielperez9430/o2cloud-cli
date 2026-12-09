//! Output for programs, schema 2 (`docs/SCHEMA.md`): with `--format json`
//! one object per run, `{"schema":2,"command",…,"items":[…],"summary":{…},
//! "error":{…}}`, its items written as they come; with `--format jsonl`
//! one event per line, from `start` to `end`. Commands hand over items
//! and a summary; this module writes them, and the end, once, whatever
//! way the run ends (done, failed, cancelled).
//!
//! In human format nothing here prints: commands print text themselves.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::Serialize;

/// This format's version.
pub const SCHEMA: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Format {
    /// Text for people (stderr for messages, stdout for results).
    #[default]
    Human,
    /// One JSON object for the run.
    Json,
    /// One JSON object per line, as things happen.
    Jsonl,
}

struct State {
    format: Format,
    command: String,
    dry_run: Option<bool>,
    /// The header (`json`) or `start` (`jsonl`) is out.
    opened: bool,
    items: usize,
    summary: Option<serde_json::Map<String, serde_json::Value>>,
    ended: bool,
    /// `retry` and `waiting` events that came before `start`: written
    /// right after it, so `start` (with its totals) is the first line.
    pending: Vec<String>,
    /// stdout, buffered: `json` writes its items here and flushes at the
    /// end (a listing of 300k files would otherwise be 300k writes);
    /// `jsonl` flushes each line, for the program reading it as it comes.
    out: Option<std::io::BufWriter<std::io::Stdout>>,
}

static STATE: Mutex<State> = Mutex::new(State {
    format: Format::Human,
    command: String::new(),
    dry_run: None,
    opened: false,
    items: 0,
    summary: None,
    ended: false,
    pending: Vec::new(),
    out: None,
});

/// Who ends the run is decided once: the run finishing, a cancel or a
/// crash. The others leave the output (and the exit code) to it.
static CLAIMED: AtomicBool = AtomicBool::new(false);
/// A panic happened, on any thread: the run ends with exit code 101.
static CRASHED: AtomicBool = AtomicBool::new(false);

/// Whether a panic happened during the run (see `crash`).
pub fn crashed() -> bool {
    CRASHED.load(Ordering::SeqCst)
}

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Set the format and the command's name (`ls`, `trash empty`…).
pub fn init(format: Format, command: &str) {
    let mut s = state();
    s.format = format;
    s.command = command.to_string();
}

pub fn format() -> Format {
    state().format
}

/// Whether the output is for a program (`json` or `jsonl`).
pub fn machine() -> bool {
    format() != Format::Human
}

/// The run is a dry run (or not): said in the header. Before anything
/// is written.
pub fn set_dry_run(dry_run: bool) {
    state().dry_run = Some(dry_run);
}

impl State {
    fn out(&mut self) -> &mut std::io::BufWriter<std::io::Stdout> {
        self.out
            .get_or_insert_with(|| std::io::BufWriter::with_capacity(1 << 16, std::io::stdout()))
    }

    /// `text`, flushed if `jsonl` (or `now`).
    fn write(&mut self, text: &str, now: bool) {
        let flush = now || self.format == Format::Jsonl;
        let out = self.out();
        let _ = out.write_all(text.as_bytes());
        if flush {
            let _ = out.flush();
        }
    }
}

/// The header or `start`, if not out yet.
fn open(s: &mut State, files: Option<u64>, bytes: Option<u64>) {
    if s.opened {
        return;
    }
    s.opened = true;
    let mut head = serde_json::Map::new();
    if s.format == Format::Jsonl {
        head.insert("event".into(), "start".into());
    }
    head.insert("schema".into(), SCHEMA.into());
    head.insert("command".into(), s.command.clone().into());
    head.insert("run".into(), crate::log::run_json());
    if let Some(dry_run) = s.dry_run {
        head.insert("dry_run".into(), dry_run.into());
    }
    match s.format {
        Format::Jsonl => {
            head.insert("files".into(), files.into());
            head.insert("bytes".into(), bytes.into());
            s.write(&format!("{}\n", serde_json::Value::Object(head)), true);
            for line in std::mem::take(&mut s.pending) {
                s.write(&line, true);
            }
        }
        Format::Json => {
            // `{…,"items":[`: the object stays open for the items.
            let text = serde_json::Value::Object(head).to_string();
            s.write(&format!("{},\"items\":[", &text[..text.len() - 1]), false);
        }
        Format::Human => {}
    }
}

/// The run starts, on `files` files and `bytes` bytes if known: `start`.
pub fn start(files: Option<u64>, bytes: Option<u64>) {
    let mut s = state();
    if s.format != Format::Human {
        open(&mut s, files, bytes);
    }
}

/// An item: written now, as an `item` event or into `items`.
pub fn item(item: &impl Serialize) {
    let mut s = state();
    if s.format == Format::Human || s.ended {
        return;
    }
    open(&mut s, None, None);
    // Written as it serializes: `{"event":"item",` and the item's fields
    // for `jsonl`; the item after a comma for `json`.
    let Ok(text) = serde_json::to_string(item) else {
        return;
    };
    match s.format {
        Format::Jsonl => {
            let fields = text.strip_prefix('{').unwrap_or(&text);
            let sep = if fields.starts_with('}') { "" } else { "," };
            s.write(&format!("{{\"event\":\"item\"{sep}{fields}\n"), true);
        }
        Format::Json => {
            let sep = if s.items == 0 { "" } else { "," };
            let out = s.out();
            let _ = out.write_all(sep.as_bytes());
            let _ = out.write_all(text.as_bytes());
        }
        Format::Human => {}
    }
    s.items += 1;
}

/// Fields of the summary, added to (or replacing) those set before.
pub fn summary(fields: serde_json::Value) {
    if let serde_json::Value::Object(map) = fields {
        state()
            .summary
            .get_or_insert_with(Default::default)
            .extend(map);
    }
}

/// An event of `jsonl` only (`progress`, `retry`, `waiting`, `phase`).
pub fn event(name: &str, fields: serde_json::Value) {
    let mut s = state();
    if s.format != Format::Jsonl || s.ended {
        return;
    }
    let mut record = serde_json::Map::new();
    record.insert("event".into(), name.into());
    if let serde_json::Value::Object(map) = fields {
        record.extend(map);
    }
    let line = format!("{}\n", serde_json::Value::Object(record));
    // A request retried before the run knows its totals: after `start`.
    if !s.opened && matches!(name, "retry" | "waiting") {
        s.pending.push(line);
        return;
    }
    open(&mut s, None, None);
    s.write(&line, true);
}

/// The end of the run, with its error if it failed: `end`, or the
/// summary and error closing the object. Once: false if a cancel or a
/// crash ended it first (and decides the exit code).
pub fn end(error: Option<&crate::error::O2Error>) -> bool {
    if CLAIMED.swap(true, Ordering::SeqCst) {
        return false;
    }
    write_end(&mut state(), error.map(|e| e.to_json()["error"].clone()));
    true
}

/// The run is cancelled (Ctrl-C, SIGTERM): its end, unless the run ended
/// first (false). Written from another thread, given 2 s: a program
/// that stopped reading stdout can't keep the process from exiting.
pub fn cancel() -> bool {
    if CLAIMED.swap(true, Ordering::SeqCst) {
        return false;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let error = crate::error::O2Error::Cancelled.to_json()["error"].clone();
        write_end(&mut state(), Some(error));
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
    true
}

/// A crash (a panic): its end, if the output is free (the panic may
/// have come while it was being written) and nothing ended it yet.
pub fn crash(message: &str) {
    CRASHED.store(true, Ordering::SeqCst);
    if CLAIMED.swap(true, Ordering::SeqCst) {
        return;
    }
    let mut s = match STATE.try_lock() {
        Ok(s) => s,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    let error = serde_json::json!({
        "code": "crash", "message": message, "retryable": false,
        "status": null, "sapi_code": null, "exit_code": 101, "run": crate::log::run_json(),
    });
    write_end(&mut s, Some(error));
}

fn write_end(s: &mut State, error: Option<serde_json::Value>) {
    if s.format == Format::Human || s.ended {
        return;
    }
    open(s, None, None);
    s.ended = true;
    let summary = serde_json::Value::Object(s.summary.take().unwrap_or_default());
    match s.format {
        Format::Jsonl => {
            let mut event = serde_json::json!({ "event": "end", "summary": summary });
            if let Some(error) = error {
                event["error"] = error;
            }
            s.write(&format!("{event}\n"), true);
        }
        Format::Json => {
            let mut tail = format!("],\"summary\":{summary}");
            if let Some(error) = error {
                tail.push_str(&format!(",\"error\":{error}"));
            }
            tail.push_str("}\n");
            s.write(&tail, true);
        }
        Format::Human => {}
    }
}

/// Which format the command line asks for, read before parsing it (for
/// an error in the command line itself): `--format json|jsonl`,
/// `--format=…`, `--json`, `--json-lines`.
pub fn asked_in(args: &[String]) -> Format {
    let mut format = Format::Human;
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => format = Format::Json,
            "--json-lines" => format = Format::Jsonl,
            "--format" => {
                if let Some(v) = it.peek() {
                    format = parse(v).unwrap_or(format);
                }
            }
            _ => {
                if let Some(v) = a.strip_prefix("--format=") {
                    format = parse(v).unwrap_or(format);
                }
            }
        }
    }
    format
}

fn parse(v: &str) -> Option<Format> {
    match v {
        "human" => Some(Format::Human),
        "json" => Some(Format::Json),
        "jsonl" => Some(Format::Jsonl),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_asked_in() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(asked_in(&args(&["ls", "--json"])), Format::Json);
        assert_eq!(asked_in(&args(&["ls", "--json-lines"])), Format::Jsonl);
        assert_eq!(asked_in(&args(&["ls", "--format", "jsonl"])), Format::Jsonl);
        assert_eq!(asked_in(&args(&["ls", "--format=json"])), Format::Json);
        assert_eq!(asked_in(&args(&["ls", "--format", "bad"])), Format::Human);
        assert_eq!(asked_in(&args(&["ls"])), Format::Human);
    }
}
