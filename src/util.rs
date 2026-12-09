//! Small formatting helpers shared between `api.rs` and `ops.rs`.

/// Format a byte count as a human-readable size (e.g. `1.5 KB`).
pub fn format_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit_idx = 0;
    while size >= 1024.0 && unit_idx < UNITS.len() - 1 {
        size /= 1024.0;
        unit_idx += 1;
    }
    if unit_idx == 0 {
        format!("{} {}", bytes, UNITS[unit_idx])
    } else {
        format!("{:.1} {}", size, UNITS[unit_idx])
    }
}

/// Format a `SystemTime` as the compact ISO 8601 timestamp the SAPI
/// expects: `YYYYMMDDTHHMMSS`. Some files carry an invalid modification
/// date: one before 1970 is given as 1970-01-01 (#24), one after 9999 as
/// the end of 9999.
pub fn system_time_to_compact_iso(t: std::time::SystemTime) -> String {
    use std::time::UNIX_EPOCH;
    const END_OF_9999: u64 = 253_402_300_799;
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        .min(END_OF_9999);
    let days_since_epoch = secs / 86400;
    // Approximate leap year handling — good enough for ~2000-2100
    let mut y = 1970;
    let mut days = days_since_epoch as i64;
    loop {
        let year_days = if is_leap(y) { 366 } else { 365 };
        if days < year_days {
            break;
        }
        days -= year_days;
        y += 1;
    }
    let month_days = if is_leap(y) {
        [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    } else {
        [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    };
    let mut m = 1;
    for &md in &month_days {
        if days < md {
            break;
        }
        days -= md;
        m += 1;
    }
    let d = days + 1;
    let time_secs = secs % 86400;
    let h = time_secs / 3600;
    let min = (time_secs % 3600) / 60;
    let s = time_secs % 60;
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}", y, m, d, h, min, s)
}

/// Format Unix seconds as `YYYY-MM-DD HH:MM UTC`.
pub fn format_unix_utc(secs: u64) -> String {
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    let c = system_time_to_compact_iso(t); // YYYYMMDDTHHMMSS
    format!(
        "{}-{}-{} {}:{} UTC",
        &c[0..4],
        &c[4..6],
        &c[6..8],
        &c[9..11],
        &c[11..13]
    )
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

/// Guess a MIME content-type from a file's extension.
pub fn mime_type_from_name(name: &str) -> String {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "txt" | "md" | "rs" | "toml" | "lock" | "py" | "js" | "ts" | "html" | "css" | "json"
        | "xml" | "yaml" | "yml" | "csv" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "heic" => "image/heic",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "tar" | "bz2" | "xz" | "7z" => "application/octet-stream",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        "ogg" => "audio/ogg",
        "php" => "application/x-httpd-php",
        _ => "application/octet-stream",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_size() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(18), "18 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(1048576), "1.0 MB");
        assert_eq!(format_size(1073741824), "1.0 GB");
        assert_eq!(format_size(1099511627776), "1.0 TB");
    }

    #[test]
    fn test_mime_type_from_name() {
        assert_eq!(mime_type_from_name("file.txt"), "text/plain");
        assert_eq!(mime_type_from_name("photo.png"), "image/png");
        assert_eq!(mime_type_from_name("doc.pdf"), "application/pdf");
        assert_eq!(mime_type_from_name("movie.mp4"), "video/mp4");
        assert_eq!(mime_type_from_name("song.mp3"), "audio/mpeg");
        assert_eq!(mime_type_from_name("clip.MOV"), "video/quicktime");
        assert_eq!(mime_type_from_name("song.flac"), "audio/flac");
        assert_eq!(mime_type_from_name("backup.zip"), "application/zip");
        assert_eq!(mime_type_from_name("script.php"), "application/x-httpd-php");
        assert_eq!(
            mime_type_from_name("unknown.xyz"),
            "application/octet-stream"
        );
    }

    #[test]
    fn test_format_unix_utc() {
        assert_eq!(format_unix_utc(1705314645), "2024-01-15 10:30 UTC");
    }

    #[test]
    fn test_system_time_to_compact_iso() {
        use std::time::UNIX_EPOCH;
        let t = UNIX_EPOCH + std::time::Duration::from_secs(1705314645);
        assert_eq!(system_time_to_compact_iso(t), "20240115T103045");
    }

    #[test]
    fn test_system_time_before_epoch() {
        // Used to panic with `SystemTimeError(1s)` (#24).
        let t = std::time::UNIX_EPOCH - std::time::Duration::from_secs(1);
        assert_eq!(system_time_to_compact_iso(t), "19700101T000000");
        // About the year 21,000: past 9999, and within what a `SystemTime`
        // can hold on Windows (up to about the year 30,000).
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(600_000_000_000);
        assert_eq!(system_time_to_compact_iso(t), "99991231T235959");
    }
}

/// `name` as O2 Cloud stores it: without the characters outside Unicode's
/// Basic Multilingual Plane (emoji such as 😀, flags, 𝔸…), which it drops
/// from file and folder names (checked live; everything else is kept).
/// Comparing local names with the cloud's goes through this.
pub fn o2_name(name: &str) -> std::borrow::Cow<'_, str> {
    if name.chars().all(|c| (c as u32) <= 0xFFFF) {
        std::borrow::Cow::Borrowed(name)
    } else {
        std::borrow::Cow::Owned(name.chars().filter(|&c| (c as u32) <= 0xFFFF).collect())
    }
}

/// The key a local name and a cloud one are matched by: the name O2 Cloud
/// keeps (`o2_name`) with its accents composed (NFC). macOS gives some
/// names decomposed (`e` + U+0301), Windows, phones and the website send
/// them composed, and O2 Cloud keeps each as it came: the same name to a
/// person, two to a byte comparison (#84). Case still counts, as it does
/// to O2 Cloud.
pub fn match_key(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    o2_name(name).nfc().collect()
}

/// `name` with its accents composed (NFC), as a new file or folder is
/// named in the cloud; as it is if composing would change what O2 Cloud
/// keeps of it (a few characters outside the Basic Multilingual Plane,
/// which it drops, compose into ones inside it it keeps), so it is still
/// found by `match_key`.
pub fn composed(name: &str) -> std::borrow::Cow<'_, str> {
    use unicode_normalization::{is_nfc_quick, IsNormalized, UnicodeNormalization};
    if is_nfc_quick(name.chars()) == IsNormalized::Yes {
        return std::borrow::Cow::Borrowed(name);
    }
    let nfc: String = name.nfc().collect();
    if match_key(&nfc) == match_key(name) {
        std::borrow::Cow::Owned(nfc)
    } else {
        std::borrow::Cow::Borrowed(name)
    }
}

/// `arg` as it can be pasted into a shell: as it is if it has nothing a
/// shell would read, else in quotes (single on Unix, `'` itself as
/// `'\''`; double on Windows, which can't have `"` in a path).
pub fn shell_arg(arg: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "-_./~:@+,=%\\".contains(c);
    if !arg.is_empty() && arg.chars().all(plain) {
        arg.to_string()
    } else if cfg!(windows) {
        format!("\"{}\"", arg)
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod shell_arg_tests {
    #[test]
    fn test_shell_arg() {
        use super::shell_arg;
        assert_eq!(shell_arg("./fotos/2024"), "./fotos/2024");
        if cfg!(unix) {
            assert_eq!(shell_arg("My Photos"), "'My Photos'");
            assert_eq!(shell_arg("\"backup\""), "'\"backup\"'");
            assert_eq!(shell_arg("it's"), "'it'\\''s'");
            assert_eq!(shell_arg("a$b"), "'a$b'");
            assert_eq!(shell_arg(""), "''");
        }
    }
}

/// `name` without the quotes wrapping it, as O2 Cloud takes them off a
/// name it stores: a pair of the same kind (`"…"` or `'…'`), as many as
/// there are (`'"a"'` is `a`; `"a'` and `a"b` keep theirs). Checked live.
fn unquoted(name: &str) -> &str {
    let mut s = name;
    while s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s = &s[1..s.len() - 1];
    }
    s
}

/// The name O2 Cloud stores for `name` when it changes more than the
/// emoji `o2_name` drops, checked live: it takes off the quotes wrapping
/// the name (`"a.jpg"` is kept as `a.jpg`), then drops the emoji, then, for
/// a file, one final dot (`a.` is kept as `a`; a folder keeps it). `None`
/// when it stores what `o2_name` says.
///
/// Only for warnings, `fix`, and keeping `--delete` off such a file's
/// copy: names are still matched as `o2_name` makes them, so a rule of O2
/// Cloud's not known here can't make two different names match.
pub fn o2_renamed(name: &str, is_dir: bool) -> Option<String> {
    let mut stored = o2_name(unquoted(name)).into_owned();
    if !is_dir && stored.ends_with('.') {
        stored.pop();
    }
    (stored != o2_name(name)).then_some(stored)
}

/// The name `fix` gives `name` so O2 Cloud stores it as it is: without the
/// quotes wrapping it nor final dots on a file, keeping its emoji where it
/// can (`o2_name` already deals with those). `None` if it needs none.
pub fn o2_steady_name(name: &str, is_dir: bool) -> Option<String> {
    o2_renamed(name, is_dir)?;
    let mut steady = name.to_string();
    // Quotes and dots, on the name as it is, until O2 Cloud has nothing
    // to change; each round makes it shorter.
    loop {
        let mut next = unquoted(&steady).to_string();
        if !is_dir && next.ends_with('.') {
            next.pop();
        }
        if next == steady {
            break;
        }
        steady = next;
    }
    // A final dot behind emoji (`a.😀`, stored as `a`): only the name as
    // O2 Cloud stores it is steady.
    while let Some(stored) = o2_renamed(&steady, is_dir) {
        if stored == steady {
            break;
        }
        steady = stored;
    }
    (steady != name).then_some(steady)
}

#[cfg(test)]
mod o2_renamed_tests {
    use super::{o2_renamed, o2_steady_name};

    #[test]
    fn test_o2_renamed() {
        let file = |n: &str| o2_renamed(n, false);
        let dir = |n: &str| o2_renamed(n, true);
        // As seen live.
        for (name, stored) in [
            ("\"q1.txt\"", "q1.txt"),
            ("'s11.txt'", "s11.txt"),
            ("'\"t3\"'", "t3"),
            ("\"'t4'\"", "t4"),
            ("''t5''", "t5"),
            ("\"\"s5.txt\"\"", "s5.txt"),
            ("'''", "'"),
            ("\"t1.\"", "t1"),
            ("\"t2\".", "\"t2\""),
            ("\"t8\".\"", "t8\""),
            ("s8\".", "s8\""),
            ("q13.", "q13"),
            ("s10...", "s10.."),
            ("s12. . .", "s12. . "),
            ("u3.😀", "u3"),
            ("\"u4😀.\"", "u4"),
            ("😀u5.", "u5"),
            ("\"s6. \"", "s6. "),
            ("\"\"", ""),
            ("''", ""),
        ] {
            assert_eq!(file(name).as_deref(), Some(stored), "{name}");
        }
        for same in [
            "\"",
            "\"t6'",
            "a\"b.txt",
            "r2\"\".txt",
            "\"s1.txt",
            "s2.txt\"",
            " \"s9.txt\" ",
            "t9.\"",
            "q2'.txt",
            "q3<a>.txt",
            "foto.jpg",
            // Emoji only: `o2_name` deals with them.
            "a 😀.txt",
            "😀",
            // Wrapped once the emoji go, but O2 Cloud looks at the name as
            // sent.
            "😀\"u1.txt\"",
            "\"u2.txt\"😀",
        ] {
            assert_eq!(file(same), None, "{same}");
        }
        // Folders: the quotes, not the dot.
        assert_eq!(dir("\"d1\"").as_deref(), Some("d1"));
        assert_eq!(dir("'e3'").as_deref(), Some("e3"));
        assert_eq!(dir("\"e4.\"").as_deref(), Some("e4."));
        assert_eq!(dir("d2."), None);
        assert_eq!(dir("d3.."), None);
        assert_eq!(dir("😀\"e1\""), None);
    }

    #[test]
    fn test_o2_steady_name() {
        let file = |n: &str| o2_steady_name(n, false);
        assert_eq!(file("\"q1.txt\"").as_deref(), Some("q1.txt"));
        assert_eq!(file("s10...").as_deref(), Some("s10"));
        assert_eq!(file("\"t2\".").as_deref(), Some("t2"));
        assert_eq!(file("'\"t3.\"'.").as_deref(), Some("t3"));
        // Emoji stay, except a final dot behind them.
        assert_eq!(file("\"a😀.txt\"").as_deref(), Some("a😀.txt"));
        assert_eq!(file("u3.😀").as_deref(), Some("u3"));
        assert_eq!(file("\"'a😀.'\".").as_deref(), Some("a😀"));
        assert_eq!(file("\"\"").as_deref(), Some(""));
        assert_eq!(file("a 😀.txt"), None);
        assert_eq!(file("foto.jpg"), None);
        assert_eq!(o2_steady_name("\"d.\"", true).as_deref(), Some("d."));
        assert_eq!(o2_steady_name("d..", true), None);
        // Whatever it gives is stored as it is.
        for n in ["\"q1.txt\"", "s10...", "'\"t3.\"'.", "u3.😀", "\"x😀.\"."] {
            let steady = file(n).unwrap();
            assert_eq!(o2_renamed(&steady, false), None, "{n} → {steady}");
        }
    }
}

#[cfg(test)]
mod o2_name_tests {
    use super::o2_name;

    #[test]
    fn test_o2_name() {
        assert_eq!(o2_name("foto.jpg"), "foto.jpg");
        assert_eq!(o2_name("canción ❤️ 漢字 ©.txt"), "canción ❤️ 漢字 ©.txt");
        assert_eq!(o2_name("a 😀.txt"), "a .txt");
        assert_eq!(o2_name("a📷b.txt"), "ab.txt");
        assert_eq!(
            o2_name("a 👨\u{200d}👩\u{200d}👧.txt"),
            "a \u{200d}\u{200d}.txt"
        );
        assert_eq!(o2_name("viaje 🇪🇸"), "viaje ");
    }
}

#[cfg(test)]
mod match_key_tests {
    use super::{composed, match_key};

    #[test]
    fn test_match_key() {
        let nfc = "canci\u{f3}n.txt";
        let nfd = "cancio\u{301}n.txt";
        assert_ne!(nfc, nfd);
        assert_eq!(match_key(nfd), nfc);
        assert_eq!(match_key(nfc), nfc);
        // Without what O2 Cloud drops, and case kept.
        assert_eq!(match_key("Cafe\u{301} \u{1F600}.txt"), "Caf\u{e9} .txt");
        assert_ne!(match_key("Docs"), match_key("docs"));
    }

    #[test]
    fn test_composed() {
        assert!(matches!(
            composed("plain.txt"),
            std::borrow::Cow::Borrowed(_)
        ));
        assert!(matches!(
            composed("canci\u{f3}n"),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(composed("cancio\u{301}n"), "canci\u{f3}n");
        // Emoji kept: O2 Cloud drops them itself.
        assert_eq!(composed("e\u{301} \u{1F600}"), "\u{e9} \u{1F600}");
        // A character O2 Cloud drops that NFC would turn into one it
        // keeps: left as it is, so it matches itself again.
        let astral = "\u{2F800}e\u{301}.txt";
        assert_eq!(composed(astral), astral);
        assert_eq!(match_key(&composed(astral)), match_key(astral));
    }
}

/// The command line's arguments, the program's first, as text: one that
/// isn't valid UTF-8 (a Latin-1 file name on Linux) is shown with `�`
/// rather than stopping the run (`std::env::args` panics on it).
pub fn args_lossy() -> Vec<String> {
    std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}
