//! `find`: files and folders by name, type, size, date and place; and
//! `du`: how much each folder holds, and how close the account is to its
//! folder limit.

use super::*;
use list::{
    added_date, file_date, file_item, folder_item, format_date, glob_match, join_path, sort_files,
    subtree_ids, Tree,
};

/// What `find --type` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum FindType {
    #[value(alias = "folders")]
    Folder,
    #[value(alias = "photos")]
    Photo,
    #[value(alias = "videos")]
    Video,
    #[value(alias = "audio")]
    Music,
    #[value(alias = "documents")]
    Document,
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
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// When taken or created (else uploaded), Unix ms: from `after` on,
    /// before `before`.
    pub after: Option<u64>,
    pub before: Option<u64>,
    /// When added to the account, Unix ms.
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

    fn name_ok(&self, name: &str) -> bool {
        self.query
            .as_deref()
            .is_none_or(|q| name.to_lowercase().contains(&q.to_lowercase()))
            && self.pattern.as_deref().is_none_or(|p| glob_match(p, name))
    }

    fn wants_folders(&self) -> bool {
        !self.files_only() && (self.types.is_empty() || self.types.contains(&FindType::Folder))
    }

    /// Whether the file `m` is one asked for (its name aside).
    fn file_ok(&self, m: &crate::api::MediaItem) -> bool {
        let name = m.name.as_deref().unwrap_or("");
        let kinds: Vec<MediaKind> = self
            .types
            .iter()
            .filter_map(|t| match t {
                FindType::Folder => None,
                FindType::Photo => Some(MediaKind::Photos),
                FindType::Video => Some(MediaKind::Videos),
                FindType::Music => Some(MediaKind::Music),
                FindType::Document => Some(MediaKind::Documents),
            })
            .collect();
        let in_range = |v: Option<u64>, from: Option<u64>, to: Option<u64>| match (from, to) {
            (None, None) => true,
            _ => v.is_some_and(|v| from.is_none_or(|f| v >= f) && to.is_none_or(|t| v < t)),
        };
        // `--type folder` alone asks for no files.
        let typed = self.types.is_empty() || kinds.iter().any(|k| k.matches(name));
        typed
            && in_range(m.size, self.min_size, self.max_size.map(|m| m + 1))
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
    let factor = match unit.trim().to_ascii_lowercase().trim_end_matches('b') {
        "" => 1.0,
        "k" | "ki" => 1024.0,
        "m" | "mi" => 1024.0 * 1024.0,
        "g" | "gi" => 1024.0 * 1024.0 * 1024.0,
        "t" | "ti" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return Err(format!("'{text}': unknown unit; use K, M, G or T")),
    };
    Ok((value * factor).round() as u64)
}

/// A date as `find --after` takes it: `YYYY`, `YYYY-MM` or `YYYY-MM-DD`
/// (UTC). The start of that year, month or day, in Unix ms; with
/// `next`, the start of the one after (so `--before 2024` and
/// `--after 2024` split at New Year, and `--before 2024-05` takes May in).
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
    if next {
        match parts.len() {
            1 => y += 1,
            2 => (y, m) = if m == 12 { (y + 1, 1) } else { (y, m + 1) },
            _ => {
                d += 1;
                if d > days_in(y, m) {
                    d = 1;
                    (y, m) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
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

/// Find the folders and files `opts` asks for, anywhere in the account
/// (or under `--in`).
pub async fn find(client: &O2Client, auth: &AuthConfig, opts: &FindOptions) -> Result<(), O2Error> {
    if !opts.anything_asked() {
        return Err(O2Error::Invalid(
            "give text to look for, or a filter (--name, --type, --min-size, --after, --in…)"
                .into(),
        ));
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
    let scope = within.map(|id| subtree_ids(id, &folders));
    let in_scope = |id: u64| scope.as_ref().is_none_or(|s| s.contains(&id));

    let mut found_folders: Vec<&crate::api::FolderEntry> = if opts.wants_folders() {
        folders
            .iter()
            .filter(|f| Some(f.id) != root && Some(f.id) != within)
            .filter(|f| in_scope(f.id) && opts.name_ok(&f.name))
            .collect()
    } else {
        Vec::new()
    };
    // By path, so each folder's subfolders follow it.
    found_folders.sort_by_cached_key(|f| {
        let path = tree.path(f.id);
        (path.to_lowercase(), path)
    });
    let mut files: Vec<&crate::api::MediaItem> = tree
        .shown_in
        .iter()
        .filter(|(folder, _)| in_scope(*folder))
        .map(|(_, m)| *m)
        .filter(|m| opts.name_ok(m.name.as_deref().unwrap_or("")) && opts.file_ok(m))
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

/// Each folder's totals, worked out once for the whole tree.
fn totals_by_folder(tree: &Tree) -> HashMap<u64, Totals> {
    let mut own: HashMap<u64, Totals> = HashMap::new();
    for (folder, m) in &tree.shown_in {
        let t = own.entry(*folder).or_default();
        t.files += 1;
        t.bytes += m.size.unwrap_or(0);
    }
    // Children before parents: each folder adds what is under it.
    let mut order: Vec<u64> = Vec::with_capacity(tree.folders.len());
    let root_ids: Vec<u64> = tree
        .folders
        .iter()
        .filter(|f| !tree.folder_name.contains_key(&f.parentid) || f.parentid == f.id)
        .map(|f| f.id)
        .collect();
    let mut stack = root_ids;
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        order.push(id);
        for child in tree.children.get(&id).into_iter().flatten() {
            stack.push(child.id);
        }
    }
    let mut totals: HashMap<u64, Totals> = HashMap::new();
    for &id in order.iter().rev() {
        let mut t = own.get(&id).copied().unwrap_or_default();
        t.folders = 1;
        for child in tree.children.get(&id).into_iter().flatten() {
            if child.id == id {
                continue;
            }
            let c = totals.get(&child.id).copied().unwrap_or_default();
            t.files += c.files;
            t.bytes += c.bytes;
            t.folders += c.folders;
        }
        totals.insert(id, t);
    }
    totals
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
    let (folders, media, trash) = tokio::join!(
        client.get_all_folders(auth),
        client.get_all_media(auth),
        client.trash_items(auth)
    );
    let (folders, media) = (folders?, media?);
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    let tree = Tree::new(&folders, &folder_name, &media);
    let target = list::resolve_target(target.map(str::to_string), &folders, &folder_name)?;
    let totals = totals_by_folder(&tree);

    // The folders to show: `target`'s, `depth` levels down, biggest first
    // within each level's parent.
    let mut rows: Vec<(u64, usize)> = Vec::new();
    fn walk(
        tree: &Tree,
        totals: &HashMap<u64, Totals>,
        id: u64,
        level: usize,
        depth: usize,
        rows: &mut Vec<(u64, usize)>,
    ) {
        if level > depth {
            return;
        }
        let mut children: Vec<_> = tree
            .children
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|c| c.id != id)
            .collect();
        children.sort_by_key(|c| {
            let t = totals.get(&c.id).copied().unwrap_or_default();
            (std::cmp::Reverse(t.bytes), c.name.to_lowercase())
        });
        for c in children {
            rows.push((c.id, level));
            walk(tree, totals, c.id, level + 1, depth, rows);
        }
    }
    walk(&tree, &totals, target, 1, depth, &mut rows);
    let whole = totals.get(&target).copied().unwrap_or_default();

    // The folder limit: the account's folders (the root aside) and those
    // the trash lists (what is inside them counts too, but isn't listed).
    let live = folders.iter().filter(|f| f.name != "/").count();
    let (trashed, trash_known) = match &trash {
        Ok(l) => (
            l.items
                .iter()
                .filter(|i| i.kind == crate::api::TrashKind::Folder)
                .count(),
            !l.truncated,
        ),
        Err(_) => (0, false),
    };
    let limit = serde_json::json!({
        "used": live + trashed, "max": crate::api::MAX_FOLDERS,
        "account": live, "trash": trash.as_ref().ok().map(|_| trashed),
        // The trash's folders hold others that count too and aren't listed.
        "at_least": true, "trash_complete": trash_known,
    });

    let target_path = tree.path(target);
    if json {
        for (id, level) in &rows {
            let t = totals.get(id).copied().unwrap_or_default();
            let f = folders.iter().find(|f| f.id == *id).unwrap();
            crate::output::item(&serde_json::json!({
                "kind": "folder", "ids": [id], "name": f.name, "path": tree.path(*id),
                "folderid": f.parentid, "size": t.bytes, "files": t.files,
                "folders": t.folders, "depth": level,
            }));
        }
        crate::output::summary(serde_json::json!({
            "path": target_path, "size": whole.bytes, "files": whole.files,
            "folders": whole.folders, "folder_limit": limit,
        }));
        return Ok(());
    }

    println!("{:>9}  {:>8}  {:>7}  PATH", "SIZE", "FILES", "FOLDERS");
    for (id, level) in &rows {
        let t = totals.get(id).copied().unwrap_or_default();
        let f = folders.iter().find(|f| f.id == *id).unwrap();
        println!(
            "{:>9}  {:>8}  {:>7}  {}{}/",
            format_size(t.bytes),
            t.files,
            t.folders,
            "  ".repeat(level - 1),
            if *level == 1 {
                tree.path(*id)
            } else {
                f.name.clone()
            }
        );
    }
    println!(
        "{:>9}  {:>8}  {:>7}  {} (total)",
        format_size(whole.bytes),
        whole.files,
        whole.folders,
        target_path
    );
    let trash_note = match &trash {
        Ok(_) if trashed > 0 => format!(
            ", {} in the trash, which count until deleted for good: `o2cloud trash empty` frees them",
            trashed
        ),
        Ok(_) => String::new(),
        Err(_) => " (the trash couldn't be listed: its folders count too)".to_string(),
    };
    println!(
        "Folders: {} of the {} O2 Cloud allows ({} in the account{}).",
        live + trashed,
        crate::api::MAX_FOLDERS,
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
        assert_eq!(parse_size("1.5m"), Ok(1_572_864));
        assert_eq!(parse_size("2GB"), Ok(2 << 30));
        assert_eq!(parse_size("1t"), Ok(1 << 40));
        assert!(parse_size("big").is_err());
        assert!(parse_size("3X").is_err());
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
            "24-01-01",
            "2024/01/01",
            "yesterday",
            "1969",
        ] {
            assert!(parse_date_from(bad).is_err(), "{bad}");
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
        // Sizes: both ends included.
        let o = opts(|o| (o.min_size, o.max_size) = (Some(50), Some(50)));
        assert!(o.file_ok(&doc) && !o.file_ok(&photo) && !o.wants_folders());
        // Dates: from `after` on, before `before`.
        let o = opts(|o| o.after = Some(1_700_000_000_000));
        assert!(o.file_ok(&photo) && !o.file_ok(&doc));
        let o = opts(|o| o.before = Some(1_700_000_000_000));
        assert!(!o.file_ok(&photo) && o.file_ok(&doc));
        let o = opts(|o| o.added_after = Some(1_700_000_000_500));
        assert!(o.file_ok(&photo) && !o.file_ok(&doc));
        // Names: text anywhere, a pattern for the whole name; any case.
        let o = opts(|o| (o.query, o.pattern) = (Some("NOT".into()), Some("*.pdf".into())));
        assert!(o.name_ok("Notes.PDF") && !o.name_ok("notes.txt") && !o.name_ok("a.pdf"));
        assert!(!FindOptions::default().anything_asked());
    }

    #[test]
    fn test_du_totals() {
        let folders: Vec<crate::api::FolderEntry> = serde_json::from_value(serde_json::json!([
            {"id": 1, "name": "/", "parentid": 0},
            {"id": 2, "name": "Fotos", "parentid": 1},
            {"id": 3, "name": "2024", "parentid": 2},
            {"id": 4, "name": "Docs", "parentid": 1},
        ]))
        .unwrap();
        let names: HashMap<u64, String> = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let media = vec![
            item(10, "a.jpg", 3, 100, 0),
            item(11, "b.jpg", 2, 10, 0),
            item(12, "c.pdf", 4, 1, 0),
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
                files: 2,
                bytes: 110,
                folders: 2
            }
        );
        assert_eq!(
            t[&1],
            Totals {
                files: 3,
                bytes: 111,
                folders: 4
            }
        );
    }
}
