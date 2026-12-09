//! `find`: files and folders by name, type, size, date and place; and
//! `du`: how much each folder holds, and how close the account is to its
//! folder limit.

use super::*;
use list::{
    added_date, file_date, file_item, folder_item, format_date, glob_match, join_path, sort_files,
    Tree,
};

/// What `find --type` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum FindType {
    #[value(alias = "folders")]
    Folder,
    #[value(aliases = ["photos", "image", "images", "picture", "pictures"])]
    Photo,
    #[value(alias = "videos")]
    Video,
    #[value(alias = "audio")]
    Music,
    #[value(aliases = ["documents", "docs", "doc"])]
    Document,
}

/// What a file is, by its extension: a photo (camera raw files too), a
/// video, music, or else a document (a name with no extension too).
pub(super) fn file_type(name: &str) -> FindType {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return FindType::Document;
    };
    if stem.is_empty() {
        return FindType::Document;
    }
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "jfif" | "png" | "gif" | "webp" | "heic" | "heif" | "avif" | "bmp"
        | "tif" | "tiff" | "svg" | "ico" | "dng" | "cr2" | "cr3" | "nef" | "arw" | "raf"
        | "orf" | "rw2" => FindType::Photo,
        "mp4" | "m4v" | "mov" | "avi" | "mkv" | "webm" | "3gp" | "3g2" | "mpg" | "mpeg" | "mts"
        | "m2ts" | "wmv" | "flv" | "vob" | "ogv" => FindType::Video,
        "mp3" | "m4a" | "wav" | "flac" | "aac" | "ogg" | "oga" | "opus" | "wma" | "aif"
        | "aiff" | "alac" | "amr" | "mid" | "midi" => FindType::Music,
        _ => FindType::Document,
    }
}

/// What `find` looks for, and how it shows it.
#[derive(Debug, Clone, Default)]
pub struct FindOptions {
    /// Text the name contains, any case.
    pub query: Option<String>,
    /// A `*`/`?` pattern the whole name matches, any case.
    pub pattern: Option<String>,
    /// Only these kinds (none: all).
    pub types: Vec<FindType>,
    /// Sizes, both ends in.
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// When taken or created (else uploaded), Unix ms: from `after` on,
    /// before `before`.
    pub after: Option<u64>,
    pub before: Option<u64>,
    /// When added to the account (`list::added_date`), Unix ms.
    pub added_after: Option<u64>,
    pub added_before: Option<u64>,
    /// Only under this folder (path or ID).
    pub within: Option<String>,
    pub list: ListOptions,
}

impl FindOptions {
    /// Filters only a file has (size, dates, a file type): folders are
    /// left out when one is given.
    fn files_only(&self) -> bool {
        self.min_size.is_some()
            || self.max_size.is_some()
            || self.after.is_some()
            || self.before.is_some()
            || self.added_after.is_some()
            || self.added_before.is_some()
            || (!self.types.is_empty() && !self.types.contains(&FindType::Folder))
    }

    /// Whether `name` has the text (`query`, already in lower case) and
    /// matches the pattern.
    fn name_ok(&self, name: &str, query: Option<&str>) -> bool {
        query.is_none_or(|q| name.to_lowercase().contains(q))
            && self.pattern.as_deref().is_none_or(|p| glob_match(p, name))
    }

    fn wants_folders(&self) -> bool {
        !self.files_only() && (self.types.is_empty() || self.types.contains(&FindType::Folder))
    }

    /// Whether the file `m` is one asked for (its name aside).
    fn file_ok(&self, m: &crate::api::MediaItem) -> bool {
        let name = m.name.as_deref().unwrap_or("");
        // From `from` on, before `to`; a date not known is out.
        let in_range = |v: Option<u64>, from: Option<u64>, to: Option<u64>| match (from, to) {
            (None, None) => true,
            _ => v.is_some_and(|v| from.is_none_or(|f| v >= f) && to.is_none_or(|t| v < t)),
        };
        // Sizes: both ends in; a size not known is out.
        let size_ok = match (self.min_size, self.max_size) {
            (None, None) => true,
            (min, max) => m
                .size
                .is_some_and(|v| min.is_none_or(|f| v >= f) && max.is_none_or(|t| v <= t)),
        };
        // `--type folder` alone asks for no files.
        (self.types.is_empty() || self.types.contains(&file_type(name)))
            && size_ok
            && in_range(file_date(m), self.after, self.before)
            && in_range(added_date(m), self.added_after, self.added_before)
    }

    fn anything_asked(&self) -> bool {
        self.query.is_some()
            || self.pattern.is_some()
            || !self.types.is_empty()
            || self.files_only()
            || self.within.is_some()
    }

    /// A request nothing could match: only folders, with a filter only
    /// files have.
    fn contradiction(&self) -> Option<String> {
        (self.types == [FindType::Folder] && self.files_only()).then(|| {
            "folders have no size or dates here: --type folder doesn't go with --min-size, \
             --max-size, --after, --before, --added-after or --added-before"
                .to_string()
        })
    }
}

/// A size as `find --min-size` takes it: bytes, or with a suffix `K`,
/// `M`, `G`, `T` (1024-based, as the sizes shown), any case, decimals
/// allowed (`1.5G`).
pub fn parse_size(text: &str) -> Result<u64, String> {
    let t = text.trim();
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let (number, unit) = t.split_at(split);
    let value: f64 = number
        .parse()
        .map_err(|_| format!("'{text}' isn't a size: try 500K, 10M or 2G"))?;
    let unit = unit.trim().to_ascii_lowercase();
    let factor = match unit.strip_suffix('b').unwrap_or(&unit) {
        "" => 1.0,
        "k" | "ki" => 1024.0,
        "m" | "mi" => 1024.0 * 1024.0,
        "g" | "gi" => 1024.0 * 1024.0 * 1024.0,
        "t" | "ti" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return Err(format!("'{text}': unknown unit; use K, M, G or T")),
    };
    let bytes = (value * factor).round();
    // Past the largest u64, `as` would quietly give the largest.
    if bytes >= u64::MAX as f64 {
        return Err(format!("'{text}' is too big"));
    }
    Ok(bytes as u64)
}

/// A date as `find --after` takes it: `YYYY`, `YYYY-MM` or `YYYY-MM-DD`
/// (UTC). The start of that year, month or day, in Unix ms; with
/// `next`, the start of the one after (so `--before 2024-05` takes all
/// of May in).
fn parse_date_at(text: &str, next: bool) -> Result<u64, String> {
    let bad = || format!("'{text}' isn't a date: use YYYY, YYYY-MM or YYYY-MM-DD");
    let parts: Vec<&str> = text.trim().split('-').collect();
    let num = |s: &str, len: usize| {
        (s.len() == len && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<i64>().unwrap())
            .ok_or_else(bad)
    };
    let (mut y, mut m, mut d) = match parts.as_slice() {
        [y] => (num(y, 4)?, 1, 1),
        [y, m] => (num(y, 4)?, num(m, 2)?, 1),
        [y, m, d] => (num(y, 4)?, num(m, 2)?, num(d, 2)?),
        _ => return Err(bad()),
    };
    let days_in = |y: i64, m: i64| match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=12).contains(&m) || d < 1 || d > days_in(y, m) || y < 1970 {
        return Err(bad());
    }
    let next_month = |y: i64, m: i64| if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    if next {
        match parts.len() {
            1 => y += 1,
            2 => (y, m) = next_month(y, m),
            _ => {
                d += 1;
                if d > days_in(y, m) {
                    d = 1;
                    (y, m) = next_month(y, m);
                }
            }
        }
    }
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let (yy, mm) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Ok(days as u64 * 86_400_000)
}

/// `--after`, `--added-after`: from the start of that day, month or year.
pub fn parse_date_from(text: &str) -> Result<u64, String> {
    parse_date_at(text, false)
}

/// `--before`, `--added-before`: up to the end of that day, month or year
/// (`--before 2024-05` takes all of May).
pub fn parse_date_until(text: &str) -> Result<u64, String> {
    parse_date_at(text, true)
}

/// The order of folders found: by path, a name at a time, so each
/// folder's subfolders follow it (`/a/x` before `/a b`).
fn path_key(path: &str) -> Vec<(String, String)> {
    path.split('/')
        .map(|c| (c.to_lowercase(), c.to_string()))
        .collect()
}

/// Find the folders and files `opts` asks for, anywhere in the account
/// (or under `--in`).
pub async fn find(client: &O2Client, auth: &AuthConfig, opts: &FindOptions) -> Result<(), O2Error> {
    if !opts.anything_asked() {
        return Err(O2Error::Invalid(
            "give text to look for, or a filter (--name, --type, --min-size, --after, --in…)"
                .into(),
        ));
    }
    if let Some(problem) = opts.contradiction() {
        return Err(O2Error::Invalid(problem));
    }
    let folders = client.get_all_folders(auth).await?;
    let media = client.get_all_media(auth).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    let tree = Tree::new(&folders, &folder_name, &media);
    let root = folders.iter().find(|f| f.name == "/").map(|f| f.id);
    // Under `--in`: its folders (itself left out) and their files.
    let within = match &opts.within {
        Some(target) => Some(list::resolve_target(
            Some(target.clone()),
            &folders,
            &folder_name,
        )?),
        None => None,
    };
    let scope = within.map(|id| tree.subtree(id));
    let in_scope = |id: u64| scope.as_ref().is_none_or(|s| s.contains(&id));
    let query = opts.query.as_deref().map(str::to_lowercase);
    let query = query.as_deref();

    let mut found_folders: Vec<&crate::api::FolderEntry> = if opts.wants_folders() {
        folders
            .iter()
            .filter(|f| Some(f.id) != root && Some(f.id) != within)
            .filter(|f| in_scope(f.id) && opts.name_ok(&f.name, query))
            .collect()
    } else {
        Vec::new()
    };
    found_folders.sort_by_cached_key(|f| path_key(&tree.path(f.id)));
    let mut files: Vec<&crate::api::MediaItem> = tree
        .shown_in
        .iter()
        .filter(|(folder, _)| in_scope(*folder))
        .map(|(_, m)| *m)
        .filter(|m| opts.name_ok(m.name.as_deref().unwrap_or(""), query) && opts.file_ok(m))
        .collect();
    let total = files.len();
    let bytes: u64 = files.iter().map(|m| m.size.unwrap_or(0)).sum();
    sort_files(&mut files, &opts.list);
    if let Some(limit) = opts.list.limit {
        files.truncate(limit);
    }
    let path_of = |m: &crate::api::MediaItem| {
        let folder = m
            .folderid
            .filter(|fid| folder_name.contains_key(fid))
            .map(|fid| tree.path(fid))
            .unwrap_or_else(|| "/".into());
        join_path(&folder, m.name.as_deref().unwrap_or(""))
    };

    if opts.list.json {
        for f in &found_folders {
            crate::output::item(&folder_item(f, tree.path(f.id)));
        }
        for m in &files {
            crate::output::item(&file_item(m, path_of(m)));
        }
        crate::output::summary(serde_json::json!({
            "query": opts.query, "folders": found_folders.len(), "files": files.len(),
            "bytes": bytes, "total": total,
        }));
        return Ok(());
    }

    if opts.list.long && !files.is_empty() {
        let which = match opts.list.sort {
            SortKey::Added => "when added",
            _ => "when taken or created",
        };
        println!("(dates: {which}, UTC)");
    }
    for f in &found_folders {
        println!("📁 {:<12}  {}/", f.id, tree.path(f.id));
    }
    for m in &files {
        let size = m.size.map(format_size).unwrap_or_else(|| "-".into());
        if opts.list.long {
            let date = format_date(list::shown_date(m, &opts.list));
            println!("📄 {:<12} {:>8}  {}  {}", m.id, size, date, path_of(m));
        } else {
            println!("📄 {:<12} {:>8}  {}", m.id, size, path_of(m));
        }
    }
    let what = opts
        .query
        .as_deref()
        .map(|q| format!(" for '{q}'"))
        .unwrap_or_default();
    if found_folders.is_empty() && total == 0 {
        println!("No results{what}");
    } else {
        let shown = if files.len() < total {
            format!(" (showing {})", files.len())
        } else {
            String::new()
        };
        println!(
            "──\n{} and {}{shown}, {}{what}",
            list::plural(found_folders.len(), "folder", "folders"),
            list::plural(total, "file", "files"),
            format_size(bytes)
        );
    }
    Ok(())
}

/// One folder's totals for `du`: everything under it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Totals {
    files: u64,
    bytes: u64,
    /// Folders under it, itself included.
    folders: u64,
}

impl Totals {
    /// Folders under it, itself left out (what `du` says).
    fn subfolders(self) -> u64 {
        self.folders.saturating_sub(1)
    }
}

/// Each folder's totals, worked out once for the whole tree. Folders no
/// root leads to (a loop) are left out.
fn totals_by_folder(tree: &Tree) -> HashMap<u64, Totals> {
    let mut own: HashMap<u64, Totals> = HashMap::new();
    for (folder, m) in &tree.shown_in {
        let t = own.entry(*folder).or_default();
        t.files += 1;
        t.bytes += m.size.unwrap_or(0);
    }
    // Children before parents: each folder adds what is under it.
    let mut order: Vec<u64> = Vec::with_capacity(tree.folders.len());
    let mut stack: Vec<u64> = tree
        .folders
        .iter()
        .filter(|f| !tree.folder_name.contains_key(&f.parentid) || f.parentid == f.id)
        .map(|f| f.id)
        .collect();
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        order.push(id);
        for child in tree.children(id) {
            stack.push(child.id);
        }
    }
    let mut totals: HashMap<u64, Totals> = HashMap::new();
    for &id in order.iter().rev() {
        let mut t = own.get(&id).copied().unwrap_or_default();
        t.folders = 1;
        for child in tree.children(id).filter(|c| c.id != id) {
            let c = totals.get(&child.id).copied().unwrap_or_default();
            t.files += c.files;
            t.bytes += c.bytes;
            t.folders += c.folders;
        }
        totals.insert(id, t);
    }
    totals
}

/// The folders `du` shows under `top`, `depth` levels down: each with its
/// level, biggest first under its parent, its subfolders after it.
fn du_rows<'a>(
    tree: &Tree<'a>,
    totals: &HashMap<u64, Totals>,
    top: u64,
    depth: usize,
) -> Vec<(&'a crate::api::FolderEntry, usize)> {
    let mut rows = Vec::new();
    // (folder, level), the next one to show last.
    let mut stack: Vec<(&crate::api::FolderEntry, usize)> = Vec::new();
    let mut seen = std::collections::HashSet::from([top]);
    let push_children =
        |stack: &mut Vec<_>, seen: &mut std::collections::HashSet<u64>, id, level| {
            let mut children: Vec<&crate::api::FolderEntry> =
                tree.children(id).filter(|c| seen.insert(c.id)).collect();
            children.sort_by_key(|c| {
                let t = totals.get(&c.id).copied().unwrap_or_default();
                (std::cmp::Reverse(t.bytes), c.name.to_lowercase(), c.id)
            });
            stack.extend(children.into_iter().rev().map(|c| (c, level)));
        };
    if depth >= 1 {
        push_children(&mut stack, &mut seen, top, 1);
    }
    while let Some((f, level)) = stack.pop() {
        rows.push((f, level));
        if level < depth {
            push_children(&mut stack, &mut seen, f.id, level + 1);
        }
    }
    rows
}

/// How much each folder under `target` holds, to `depth` levels below it,
/// biggest first; and how many folders the account has of the most O2
/// Cloud allows, the trash's included.
pub async fn du(
    client: &O2Client,
    auth: &AuthConfig,
    target: Option<&str>,
    depth: usize,
    json: bool,
) -> Result<(), O2Error> {
    // The trash's folders: O2 Cloud lists them before its files, so this
    // stops at its first page with a file, not at the end of the trash.
    let (folders, media, trash) = tokio::join!(
        client.get_all_folders(auth),
        client.get_all_media(auth),
        client.trash_folders_at_least(usize::MAX, auth)
    );
    let (folders, media) = (folders?, media?);
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    let tree = Tree::new(&folders, &folder_name, &media);
    let target = list::resolve_target(target.map(str::to_string), &folders, &folder_name)?;
    let totals = totals_by_folder(&tree);
    let rows = du_rows(&tree, &totals, target, depth);
    let whole = totals.get(&target).copied().unwrap_or_default();

    // The folder limit: the account's folders (the root aside) and those
    // the trash lists. Those hold others that count too and aren't
    // listed, so with any there (or a trash that couldn't be listed) it
    // is at least that.
    let live = folders.iter().filter(|f| f.name != "/").count();
    let trashed = trash.as_ref().copied().unwrap_or(0);
    let at_least = trashed > 0 || trash.is_err();
    let target_path = tree.path(target);

    if json {
        for (f, level) in &rows {
            let t = totals.get(&f.id).copied().unwrap_or_default();
            crate::output::item(&serde_json::json!({
                "kind": "folder", "ids": [f.id], "name": f.name, "path": tree.path(f.id),
                "folderid": f.parentid, "size": t.bytes, "files": t.files,
                "folders": t.subfolders(), "depth": level,
            }));
        }
        crate::output::summary(serde_json::json!({
            "path": target_path, "bytes": whole.bytes, "files": whole.files,
            "folders": whole.subfolders(),
            "folder_limit": {
                "used": live + trashed, "max": crate::api::MAX_FOLDERS,
                "account": live, "trash": trash.as_ref().ok(), "at_least": at_least,
            },
        }));
        return Ok(());
    }

    println!("{:>9}  {:>8}  {:>7}  PATH", "SIZE", "FILES", "FOLDERS");
    for (f, level) in &rows {
        let t = totals.get(&f.id).copied().unwrap_or_default();
        println!(
            "{:>9}  {:>8}  {:>7}  {}{}/",
            format_size(t.bytes),
            t.files,
            t.subfolders(),
            "  ".repeat(level - 1),
            if *level == 1 {
                tree.path(f.id)
            } else {
                f.name.clone()
            }
        );
    }
    println!(
        "{:>9}  {:>8}  {:>7}  {} (total)",
        format_size(whole.bytes),
        whole.files,
        whole.subfolders(),
        target_path
    );
    let trash_note = match &trash {
        Ok(0) => String::new(),
        Ok(n) => format!(
            ", {n} in the trash and what they hold, which count until deleted for good: \
             `o2cloud trash empty` frees them"
        ),
        Err(_) => "; the trash couldn't be listed, and its folders count too".to_string(),
    };
    println!(
        "Folders: {}{} of the {} {} allows ({} in the account{}).",
        if at_least { "at least " } else { "" },
        live + trashed,
        crate::api::MAX_FOLDERS,
        crate::service::current().name(),
        live,
        trash_note
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_size() {
        assert_eq!(parse_size("500"), Ok(500));
        assert_eq!(parse_size("1K"), Ok(1024));
        assert_eq!(parse_size("1kib"), Ok(1024));
        assert_eq!(parse_size(".5K"), Ok(512));
        assert_eq!(parse_size("1.5m"), Ok(1_572_864));
        assert_eq!(parse_size("2GB"), Ok(2 << 30));
        assert_eq!(parse_size("1t"), Ok(1 << 40));
        for bad in ["big", "3X", "5bb", "16777216T", "18446744073709551615", ""] {
            assert!(parse_size(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_parse_dates() {
        let day = 86_400_000;
        assert_eq!(parse_date_from("1970"), Ok(0));
        assert_eq!(parse_date_from("1970-01-02"), Ok(day));
        assert_eq!(parse_date_from("2024-03-01"), Ok(1_709_251_200_000));
        // The end of a day, month or year: the start of the next.
        assert_eq!(
            parse_date_until("2024-02-28"),
            parse_date_from("2024-02-29")
        );
        assert_eq!(
            parse_date_until("2023-02-28"),
            parse_date_from("2023-03-01")
        );
        assert_eq!(
            parse_date_until("2000-02-29"),
            parse_date_from("2000-03-01")
        );
        assert_eq!(
            parse_date_until("2100-02-28"),
            parse_date_from("2100-03-01")
        );
        assert_eq!(
            parse_date_until("2024-01-31"),
            parse_date_from("2024-02-01")
        );
        assert_eq!(
            parse_date_until("2024-04-30"),
            parse_date_from("2024-05-01")
        );
        assert_eq!(parse_date_until("2024-02"), parse_date_from("2024-03"));
        assert_eq!(parse_date_until("2024-12"), parse_date_from("2025"));
        assert_eq!(
            parse_date_until("2024-12-31"),
            parse_date_from("2025-01-01")
        );
        assert_eq!(parse_date_until("2024"), parse_date_from("2025"));
        for bad in [
            "2024-13",
            "2023-02-29",
            "2100-02-29",
            "24-01-01",
            "2024/01/01",
            "yesterday",
            "1969",
        ] {
            assert!(parse_date_from(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_file_type() {
        for (name, t) in [
            ("a.JPG", FindType::Photo),
            ("scan.tiff", FindType::Photo),
            ("raw.CR2", FindType::Photo),
            ("raw.rw2", FindType::Photo),
            ("raw.orf", FindType::Photo),
            ("clip.3gp", FindType::Video),
            ("song.opus", FindType::Music),
            ("notes.pdf", FindType::Document),
            ("jpg", FindType::Document),
            (".jpg", FindType::Document),
            ("README", FindType::Document),
        ] {
            assert_eq!(file_type(name), t, "{name}");
        }
    }

    fn item(id: u64, name: &str, folder: u64, size: u64, created: u64) -> crate::api::MediaItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "folder": folder, "size": size,
            "creationdate": created, "uploaded": created + 1000,
        }))
        .unwrap()
    }

    #[test]
    fn test_find_filters() {
        let photo = item(1, "a.JPG", 2, 5000, 1_700_000_000_000);
        let doc = item(2, "notes.pdf", 2, 50, 1_600_000_000_000);
        let opts = |f: fn(&mut FindOptions)| {
            let mut o = FindOptions::default();
            f(&mut o);
            o
        };
        let o = opts(|o| o.types = vec![FindType::Photo]);
        assert!(o.file_ok(&photo) && !o.file_ok(&doc) && !o.wants_folders());
        let o = opts(|o| o.types = vec![FindType::Folder]);
        assert!(!o.file_ok(&photo) && o.wants_folders());
        let o = opts(|o| o.types = vec![FindType::Folder, FindType::Document]);
        assert!(o.file_ok(&doc) && !o.file_ok(&photo) && o.wants_folders());
        // Sizes: both ends in, the largest too.
        let o = opts(|o| (o.min_size, o.max_size) = (Some(50), Some(50)));
        assert!(o.file_ok(&doc) && !o.file_ok(&photo) && !o.wants_folders());
        let o = opts(|o| o.max_size = Some(u64::MAX));
        assert!(o.file_ok(&doc) && o.file_ok(&photo));
        let o = opts(|o| o.min_size = Some(5001));
        assert!(!o.file_ok(&photo));
        // Dates: from `after` on, before `before`.
        let o = opts(|o| o.after = Some(1_700_000_000_000));
        assert!(o.file_ok(&photo) && !o.file_ok(&doc));
        let o = opts(|o| o.before = Some(1_700_000_000_000));
        assert!(!o.file_ok(&photo) && o.file_ok(&doc));
        let o = opts(|o| o.before = Some(1_700_000_000_001));
        assert!(o.file_ok(&photo));
        let o = opts(|o| o.added_after = Some(1_700_000_000_500));
        assert!(o.file_ok(&photo) && !o.file_ok(&doc));
        // Names: text anywhere, a pattern for the whole name; any case.
        let o = opts(|o| o.pattern = Some("*.pdf".into()));
        assert!(o.name_ok("Notes.PDF", Some("not")) && !o.name_ok("notes.txt", Some("not")));
        assert!(!o.name_ok("a.pdf", Some("not")));
        assert!(!FindOptions::default().anything_asked());
        // Only folders, with a filter only files have.
        assert!(
            opts(|o| (o.types, o.min_size) = (vec![FindType::Folder], Some(1)))
                .contradiction()
                .is_some()
        );
        assert!(opts(
            |o| (o.types, o.min_size) = (vec![FindType::Folder, FindType::Photo], Some(1))
        )
        .contradiction()
        .is_none());
    }

    #[test]
    fn test_path_order() {
        let mut paths = ["/a b", "/a/x", "/A.b", "/a", "/a-b", "/a/x/y", "/b"];
        paths.sort_by_key(|p| path_key(p));
        assert_eq!(
            paths,
            ["/a", "/a/x", "/a/x/y", "/a b", "/a-b", "/A.b", "/b"]
        );
    }

    fn folders(list: serde_json::Value) -> Vec<crate::api::FolderEntry> {
        serde_json::from_value(list).unwrap()
    }

    #[test]
    fn test_du_totals_and_rows() {
        let folders = folders(serde_json::json!([
            {"id": 1, "name": "/", "parentid": 0},
            {"id": 2, "name": "Fotos", "parentid": 1},
            {"id": 3, "name": "2024", "parentid": 2},
            {"id": 4, "name": "Docs", "parentid": 1},
            {"id": 5, "name": "2023", "parentid": 2},
        ]));
        let names: HashMap<u64, String> = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let media = vec![
            item(10, "a.jpg", 3, 100, 0),
            item(11, "b.jpg", 2, 10, 0),
            item(12, "c.pdf", 4, 1, 0),
            item(13, "d.jpg", 5, 50, 0),
        ];
        let tree = Tree::new(&folders, &names, &media);
        let t = totals_by_folder(&tree);
        assert_eq!(
            t[&3],
            Totals {
                files: 1,
                bytes: 100,
                folders: 1
            }
        );
        assert_eq!(
            t[&2],
            Totals {
                files: 3,
                bytes: 160,
                folders: 3
            }
        );
        assert_eq!(
            t[&1],
            Totals {
                files: 4,
                bytes: 161,
                folders: 5
            }
        );
        assert_eq!((t[&1].subfolders(), t[&3].subfolders()), (4, 0));
        let rows = |depth| {
            du_rows(&tree, &t, 1, depth)
                .iter()
                .map(|(f, l)| (f.id, *l))
                .collect::<Vec<_>>()
        };
        assert_eq!(rows(0), []);
        assert_eq!(rows(1), [(2, 1), (4, 1)]);
        // Each folder's subfolders right after it, biggest first.
        assert_eq!(rows(2), [(2, 1), (3, 2), (5, 2), (4, 1)]);
    }

    #[test]
    fn test_du_loops() {
        // 7 and 8 are each other's parent, with no root above them: left
        // out, without going round forever.
        let folders = folders(serde_json::json!([
            {"id": 1, "name": "/", "parentid": 0},
            {"id": 7, "name": "a", "parentid": 8},
            {"id": 8, "name": "b", "parentid": 7},
            {"id": 9, "name": "self", "parentid": 9},
        ]));
        let names: HashMap<u64, String> = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let media = vec![item(10, "a.jpg", 7, 100, 0)];
        let tree = Tree::new(&folders, &names, &media);
        let t = totals_by_folder(&tree);
        assert!(!t.contains_key(&7));
        assert_eq!(
            t[&9],
            Totals {
                files: 0,
                bytes: 0,
                folders: 1
            }
        );
        assert_eq!(du_rows(&tree, &t, 7, 1_000_000).len(), 1);
    }
}
