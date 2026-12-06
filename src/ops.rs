use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::api::{O2Client, UploadMeta};
use crate::config::AuthConfig;
use crate::error::O2Error;
use crate::util::{
    format_size, format_unix_utc, mime_type_from_name, o2_name, system_time_to_compact_iso,
};

mod download_dir;
pub use download_dir::{download_dir, download_label, DownloadDirOptions};
mod labels;
pub use labels::{find_label, label_media, list_labels, show_label, LabelKind};
mod media;
pub use media::{list_media_kind, show_thumbnails, MediaKind};
mod mirror;
pub use mirror::DEFAULT_DELETE_MAX;
pub mod trash;
mod zipup;
pub use zipup::{discard_zip, prepare_zip, upload_prepared_zip};

// ------------------------------------------------------------------
// List
// ------------------------------------------------------------------

/// How `ls` orders files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum SortKey {
    Name,
    Size,
    Date,
    // When the file was added to the account (the web's "added date").
    #[value(alias = "uploaded")]
    Added,
}

/// Display options for `ls`.
#[derive(Debug, Clone)]
pub struct ListOptions {
    /// Every file under the folder, recursively, as a flat list.
    pub all: bool,
    /// Hierarchical tree view.
    pub tree: bool,
    /// Only the files directly in the folder, without listing the whole
    /// account (so no subfolder totals).
    pub folder_only: bool,
    /// Only the files with no (known) folder, shown in the root.
    pub no_folder: bool,
    pub sort: SortKey,
    pub reverse: bool,
    /// Also show each file's date.
    pub long: bool,
    /// Only items whose name matches this `*`/`?` pattern.
    pub pattern: Option<String>,
    /// Show at most this many files.
    pub limit: Option<usize>,
    pub json: bool,
}

/// List files with multiple display modes:
/// - Default: folder contents (direct children), root if no `path`
/// - `path`: folder path (e.g. `/Photos/2024`) or ID (e.g. `12345678`)
/// - `all`: every file under the folder, as a flat list
/// - `tree`: hierarchical tree view
pub async fn list_folder(
    client: &O2Client,
    auth: &AuthConfig,
    path: Option<String>,
    opts: &ListOptions,
) -> Result<(), O2Error> {
    let folders = client.get_all_folders(auth).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    if opts.folder_only {
        let target = resolve_target(path, &folders, &folder_name)?;
        let media = client.get_folder_media(target, auth).await?;
        print_folder_contents(&Tree::new(&folders, &folder_name, &media), target, opts);
        return Ok(());
    }
    let media = client.get_all_media(auth).await?;

    if media.is_empty() && folders.is_empty() {
        if opts.json {
            println!("[]");
        } else {
            println!("(empty)");
        }
        return Ok(());
    }

    // Resolve target folder
    let target = resolve_target(path, &folders, &folder_name)?;

    let tree = Tree::new(&folders, &folder_name, &media);
    if opts.tree {
        print_tree(&tree, target, "", true, opts);
    } else if opts.all {
        print_flat_all(&tree, target, opts);
    } else {
        print_folder_contents(&tree, target, opts);
    }

    Ok(())
}

// ------------------------------------------------------------------
// Display helpers
// ------------------------------------------------------------------

/// The folder tree and the files shown in each folder, indexed once so
/// `ls` takes time in proportion to the files and folders rather than to
/// their product (minutes on an account with tens of thousands of files).
///
/// Files without a folder, or whose folder isn't in the folder list (the
/// server can return a fresh upload like that while it's still processing
/// it), are shown in the root, as `find` already shows them — otherwise
/// they'd appear nowhere.
struct Tree<'a> {
    folders: &'a [crate::api::FolderEntry],
    folder_name: &'a HashMap<u64, String>,
    /// Each folder's subfolders, in the order of `folders`.
    children: HashMap<u64, Vec<&'a crate::api::FolderEntry>>,
    /// The folder each file is shown in, in the order of `media`.
    shown_in: Vec<(u64, &'a crate::api::MediaItem)>,
    /// The files shown in each folder, in the order of `media`.
    files: HashMap<u64, Vec<&'a crate::api::MediaItem>>,
    /// Paths of the folders asked for so far (see `path`).
    paths: std::cell::RefCell<HashMap<u64, String>>,
}

impl<'a> Tree<'a> {
    fn new(
        folders: &'a [crate::api::FolderEntry],
        folder_name: &'a HashMap<u64, String>,
        media: &'a [crate::api::MediaItem],
    ) -> Self {
        let mut children: HashMap<u64, Vec<&crate::api::FolderEntry>> = HashMap::new();
        for f in folders {
            children.entry(f.parentid).or_default().push(f);
        }
        let root = folders.iter().find(|f| f.name == "/").map(|f| f.id);
        let shown_in: Vec<_> = media
            .iter()
            .filter_map(|m| match m.folderid {
                Some(fid) if folder_name.contains_key(&fid) => Some((fid, m)),
                _ => root.map(|root| (root, m)),
            })
            .collect();
        let mut files: HashMap<u64, Vec<&crate::api::MediaItem>> = HashMap::new();
        for &(folder, m) in &shown_in {
            files.entry(folder).or_default().push(m);
        }
        Tree {
            folders,
            folder_name,
            children,
            shown_in,
            files,
            paths: Default::default(),
        }
    }

    /// The files shown in `folder` itself.
    fn files_in(&self, folder: u64) -> impl Iterator<Item = &'a crate::api::MediaItem> + '_ {
        self.files.get(&folder).into_iter().flatten().copied()
    }

    /// The subfolders of `folder`.
    fn children(&self, folder: u64) -> impl Iterator<Item = &'a crate::api::FolderEntry> + '_ {
        self.children.get(&folder).into_iter().flatten().copied()
    }

    /// `folder` and every folder below it.
    fn subtree(&self, folder: u64) -> std::collections::HashSet<u64> {
        let mut ids = std::collections::HashSet::from([folder]);
        let mut stack = vec![folder];
        while let Some(id) = stack.pop() {
            for child in self.children(id) {
                if ids.insert(child.id) {
                    stack.push(child.id);
                }
            }
        }
        ids
    }

    /// The files in `folder` and below, in the order of `media`.
    fn files_under(&self, folder: u64) -> impl Iterator<Item = &'a crate::api::MediaItem> + '_ {
        let ids = self.subtree(folder);
        self.shown_in
            .iter()
            .filter(move |(f, _)| ids.contains(f))
            .map(|&(_, m)| m)
    }

    /// Number of files and their total size in `folder` and below.
    fn totals(&self, folder: u64) -> (usize, u64) {
        self.subtree(folder)
            .iter()
            .flat_map(|&id| self.files_in(id))
            .fold((0, 0), |(n, size), m| (n + 1, size + m.size.unwrap_or(0)))
    }

    /// `resolve_path`, remembered per folder.
    fn path(&self, folder: u64) -> String {
        if let Some(path) = self.paths.borrow().get(&folder) {
            return path.clone();
        }
        let path = resolve_path(folder, self.folder_name, self.folders);
        self.paths.borrow_mut().insert(folder, path.clone());
        path
    }
}

/// Case-insensitive match of `name` against a pattern where `*` matches
/// any run of characters and `?` exactly one.
fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni) = (0, 0);
    // Where the last `*` was, and the name position it's matched up to
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if let Some((sp, sn)) = star {
            // Let the last `*` swallow one more character
            pi = sp + 1;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

fn name_matches(name: &str, opts: &ListOptions) -> bool {
    opts.pattern.as_deref().is_none_or(|p| glob_match(p, name))
}

/// The date shown and sorted on: when the file was created (for a photo,
/// when it was taken), or else when it was uploaded. Unix milliseconds.
fn file_date(item: &crate::api::MediaItem) -> Option<u64> {
    item.creationdate.or(item.date)
}

/// When the file was added to the account; for a file listed before
/// O2 Cloud said so, when it last changed there. Unix milliseconds.
fn added_date(item: &crate::api::MediaItem) -> Option<u64> {
    item.uploaded.or(item.date)
}

/// The date `ls -l` shows: when the file was added with `-s added`
/// (none if O2 Cloud didn't say, as in JSON), else `file_date`.
fn shown_date(item: &crate::api::MediaItem, opts: &ListOptions) -> Option<u64> {
    match opts.sort {
        SortKey::Added => item.uploaded,
        _ => file_date(item),
    }
}

fn format_date(ms: Option<u64>) -> String {
    match ms {
        Some(ms) => {
            let s = format_unix_utc(ms / 1000);
            s.trim_end_matches(" UTC").to_string()
        }
        None => "-".repeat(16),
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` for JSON output.
pub fn format_date_iso(ms: Option<u64>) -> serde_json::Value {
    match ms {
        Some(ms) => {
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms);
            let c = system_time_to_compact_iso(t); // YYYYMMDDTHHMMSS
            format!(
                "{}-{}-{}T{}:{}:{}Z",
                &c[0..4],
                &c[4..6],
                &c[6..8],
                &c[9..11],
                &c[11..13],
                &c[13..15]
            )
            .into()
        }
        None => serde_json::Value::Null,
    }
}

/// Sort files by `opts.sort`, ties broken by name.
fn sort_files(files: &mut [&crate::api::MediaItem], opts: &ListOptions) {
    // By the chosen key, then by name ignoring case, then exactly. The
    // keys are worked out once per file, not once per comparison.
    files.sort_by_cached_key(|m| {
        let primary = match opts.sort {
            SortKey::Name => None,
            SortKey::Size => m.size,
            SortKey::Date => file_date(m),
            SortKey::Added => added_date(m),
        };
        let name = m.name.as_deref().unwrap_or("");
        (primary, name.to_lowercase(), name.to_string())
    });
    if opts.reverse {
        files.reverse();
    }
}

fn sort_folders(folders: &mut [&crate::api::FolderEntry]) {
    folders.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// `folder_id` and every folder below it.
fn subtree_ids(
    folder_id: u64,
    folders: &[crate::api::FolderEntry],
) -> std::collections::HashSet<u64> {
    let mut ids = std::collections::HashSet::from([folder_id]);
    let mut stack = vec![folder_id];
    while let Some(id) = stack.pop() {
        for child in folders.iter().filter(|f| f.parentid == id) {
            if ids.insert(child.id) {
                stack.push(child.id);
            }
        }
    }
    ids
}

/// Apply the name filter, sort, then the limit. Returns the files to
/// show and how many matched in total.
fn select_files<'a>(
    files: impl Iterator<Item = &'a crate::api::MediaItem>,
    opts: &ListOptions,
) -> (Vec<&'a crate::api::MediaItem>, usize, u64) {
    let mut files: Vec<_> = files
        .filter(|m| name_matches(m.name.as_deref().unwrap_or(""), opts))
        .collect();
    let total = files.len();
    let total_size = files.iter().map(|m| m.size.unwrap_or(0)).sum();
    sort_files(&mut files, opts);
    if let Some(limit) = opts.limit {
        files.truncate(limit);
    }
    (files, total, total_size)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", n, if n == 1 { one } else { many })
}

fn file_json(item: &crate::api::MediaItem, path: Option<String>) -> serde_json::Value {
    let mut v = serde_json::json!({
        "id": item.id,
        "name": item.name,
        "size": item.size,
        "date": format_date_iso(file_date(item)),
        "added": format_date_iso(item.uploaded),
    });
    if let Some(path) = path {
        v["path"] = path.into();
    }
    v
}

/// Print one JSON value to stdout, for `--json`.
/// Set once a command has printed its JSON result, so an error after it
/// isn't printed as a second JSON value (stdout holds one).
pub static PRINTED_JSON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn print_json(v: &serde_json::Value) {
    PRINTED_JSON.store(true, std::sync::atomic::Ordering::Relaxed);
    println!(
        "{}",
        serde_json::to_string_pretty(v).unwrap_or_else(|_| "null".into())
    );
}

/// Footer for the table views: what matched, its size, and how many
/// files weren't shown.
fn print_summary(folders: usize, shown: usize, total: usize, total_size: u64) {
    let mut parts = Vec::new();
    if folders > 0 {
        parts.push(plural(folders, "folder", "folders"));
    }
    parts.push(plural(total, "file", "files"));
    println!();
    println!(
        "  {}, {} in total",
        parts.join(", "),
        format_size(total_size)
    );
    if shown < total {
        println!("  showing the first {} — raise --limit to see more", shown);
    }
}

fn print_folder_contents(tree: &Tree, target: u64, opts: &ListOptions) {
    let path = tree.path(target);

    let mut child_folders: Vec<_> = tree
        .children(target)
        .filter(|f| f.name != "/" && name_matches(&f.name, opts) && !opts.no_folder)
        .collect();
    sort_folders(&mut child_folders);
    // Without the whole account (`folder_only`), what's in a subfolder
    // isn't known.
    let folder_sizes: Vec<Option<(usize, u64)>> = child_folders
        .iter()
        .map(|f| (!opts.folder_only).then(|| tree.totals(f.id)))
        .collect();
    let (files, total, total_size) = select_files(
        tree.files_in(target).filter(|m| {
            !opts.no_folder
                || !m
                    .folderid
                    .is_some_and(|f| tree.folder_name.contains_key(&f))
        }),
        opts,
    );

    if opts.json {
        let folders_json: Vec<_> = child_folders
            .iter()
            .zip(&folder_sizes)
            .map(|(f, totals)| {
                let (n, size) = totals.unzip();
                serde_json::json!({ "id": f.id, "name": f.name, "files": n, "size": size })
            })
            .collect();
        let files_json: Vec<_> = files.iter().map(|m| file_json(m, None)).collect();
        print_json(&serde_json::json!({
            "path": path,
            "folders": folders_json,
            "files": files_json,
        }));
        return;
    }

    // Breadcrumb
    let show_path = if path == "/" {
        "/".to_string()
    } else {
        format!("{}/", path)
    };
    println!("📁 {}", show_path);
    println!();

    if files.is_empty() && child_folders.is_empty() {
        if opts.pattern.is_some() {
            println!("  (nothing matches)");
        } else {
            println!("  (empty folder)");
        }
        return;
    }

    // Size the ID column to the longest ID shown
    let id_width = child_folders
        .iter()
        .map(|f| f.id)
        .chain(files.iter().map(|m| m.id))
        .map(|id| id.to_string().len())
        .max()
        .unwrap_or(8);

    // Subfolders
    let name_width = child_folders
        .iter()
        .map(|f| f.name.chars().count() + 1)
        .max()
        .unwrap_or(0);
    for (f, totals) in child_folders.iter().zip(&folder_sizes) {
        match totals {
            Some((n, size)) => println!(
                "  {:<id_width$}  📁 {:<name_width$}  {}, {}",
                f.id,
                format!("{}/", f.name),
                plural(*n, "file", "files"),
                format_size(*size),
            ),
            None => println!("  {:<id_width$}  📁 {}/", f.id, f.name),
        }
    }
    if !child_folders.is_empty() && !files.is_empty() {
        println!();
    }

    // Files
    for item in &files {
        let name = item.name.as_deref().unwrap_or("?");
        let size = item.size.map(format_size).unwrap_or_else(|| "-".into());
        if opts.long {
            let date = format_date(shown_date(item, opts));
            println!("  {:<id_width$}  {:>9}  {}  {}", item.id, size, date, name);
        } else {
            println!("  {:<id_width$}  {:>9}  {}", item.id, size, name);
        }
    }

    // The total size includes what's inside the subfolders, when known.
    let folders_size: u64 = folder_sizes.iter().flatten().map(|&(_, size)| size).sum();
    print_summary(
        child_folders.len(),
        files.len(),
        total,
        total_size + folders_size,
    );
    if opts.folder_only && !child_folders.is_empty() {
        println!("  (not counting what's in the subfolders: --folder-only)");
    }
}

fn print_flat_all(tree: &Tree, target: u64, opts: &ListOptions) {
    let (files, total, total_size) = select_files(tree.files_under(target), opts);
    let full_path = |item: &crate::api::MediaItem| {
        let name = item.name.as_deref().unwrap_or("?");
        let path = item
            .folderid
            .filter(|fid| tree.folder_name.contains_key(fid))
            .map(|fid| tree.path(fid))
            .unwrap_or_else(|| "/".into());
        if path == "/" {
            format!("/{}", name)
        } else {
            format!("{}/{}", path, name)
        }
    };

    if opts.json {
        let files_json: Vec<_> = files
            .iter()
            .map(|m| file_json(m, Some(full_path(m))))
            .collect();
        print_json(&serde_json::Value::Array(files_json));
        return;
    }

    let id_width = files
        .iter()
        .map(|m| m.id.to_string().len())
        .max()
        .unwrap_or(2)
        .max(2);
    if opts.long {
        println!(
            "{:<id_width$}  {:>9}  {:<16}  PATH",
            "ID",
            "SIZE",
            if opts.sort == SortKey::Added {
                "ADDED (UTC)"
            } else {
                "DATE (UTC)"
            }
        );
        println!("{:<id_width$}  {:>9}  {:<16}  ──", "──", "──", "──");
    } else {
        println!("{:<id_width$}  {:>9}  PATH", "ID", "SIZE");
        println!("{:<id_width$}  {:>9}  ──", "──", "──");
    }

    for item in &files {
        let size = item.size.map(format_size).unwrap_or_else(|| "-".into());
        if opts.long {
            let date = format_date(shown_date(item, opts));
            println!(
                "{:<id_width$}  {:>9}  {}  {}",
                item.id,
                size,
                date,
                full_path(item)
            );
        } else {
            println!("{:<id_width$}  {:>9}  {}", item.id, size, full_path(item));
        }
    }

    print_summary(0, files.len(), total, total_size);
}

fn print_tree(tree: &Tree, current: u64, prefix: &str, is_last: bool, opts: &ListOptions) {
    let name = tree
        .folder_name
        .get(&current)
        .map(|s| s.as_str())
        .unwrap_or("?");

    // Root: just print "/"
    if name == "/" && prefix.is_empty() {
        println!("📁 /");
    } else {
        let connector = if is_last { "└── " } else { "├── " };
        println!("{}{}📁 {}/", prefix, connector, name);
    }

    let new_prefix = if prefix.is_empty() {
        "    ".to_string()
    } else if is_last {
        format!("{}    ", prefix)
    } else {
        format!("{}│   ", prefix)
    };

    // Files in this folder
    let (here, _, _) = select_files(tree.files_in(current), opts);

    // Child folders (excluding root which has parentid=0)
    let mut children: Vec<_> = tree
        .children(current)
        .filter(|f| f.name != "/" && f.parentid != 0)
        .collect();
    sort_folders(&mut children);

    let total = here.len() + children.len();
    let mut idx = 0;

    for item in &here {
        idx += 1;
        let last = idx == total;
        let conn = if last { "└── " } else { "├── " };
        let fname = item.name.as_deref().unwrap_or("?");
        let size = item.size.map(format_size).unwrap_or_else(|| "-".into());
        if opts.long {
            let date = format_date(shown_date(item, opts));
            println!("{}{}📄 {}  ({}, {})", new_prefix, conn, fname, size, date);
        } else {
            println!("{}{}📄 {}  ({})", new_prefix, conn, fname, size);
        }
    }

    for child in children.iter() {
        idx += 1;
        let last = idx == total;
        print_tree(tree, child.id, &new_prefix, last, opts);
    }
}

/// Resolve a user-supplied path string to a folder ID.
///
/// Supported formats:
/// - `None` → root folder
/// - `"12345678"` (numeric) → direct ID, or a root folder with that name
///   (e.g. `2024`) if no folder has that ID
/// - `"/Photos/2024"` (absolute path) → traverse tree
/// - `"app"` (single name) → search direct children of root
fn resolve_target(
    path: Option<String>,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
) -> Result<u64, O2Error> {
    let path = match path {
        Some(p) => p,
        None => {
            return Ok(folders
                .iter()
                .find(|f| f.name == "/")
                .map(|f| f.id)
                .unwrap_or(0));
        }
    };

    // Numeric → direct folder ID; otherwise fall through and treat it as
    // a folder name, so folders like `2024` stay reachable.
    if let Ok(id) = path.parse::<u64>() {
        if folder_name.contains_key(&id) {
            return Ok(id);
        }
    }

    // Absolute path → split and traverse
    let parts: Vec<&str> = if let Some(stripped) = path.strip_prefix('/') {
        stripped.split('/').filter(|s| !s.is_empty()).collect()
    } else {
        path.split('/').filter(|s| !s.is_empty()).collect()
    };

    if parts.is_empty() {
        return Ok(folders
            .iter()
            .find(|f| f.name == "/")
            .map(|f| f.id)
            .unwrap_or(0));
    }

    // Build parent→children index
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    for f in folders {
        children.entry(f.parentid).or_default().push(f.id);
    }

    // Find root
    let root = folders
        .iter()
        .find(|f| f.name == "/")
        .map(|f| f.id)
        .unwrap_or(0);

    // Traverse from root
    let mut current = root;
    for part in &parts {
        let kids = children.get(&current).ok_or_else(|| {
            O2Error::NotFound(format!(
                "Folder '{}' has no children",
                folder_name.get(&current).unwrap_or(&"?".into())
            ))
        })?;
        let found = kids.iter().find_map(|kid| {
            folder_name
                .get(kid)
                .and_then(|name| if name == *part { Some(*kid) } else { None })
        });
        match found {
            Some(id) => current = id,
            None => {
                // The same name with its accents encoded otherwise (#84):
                // the composed one first, then the oldest; else one that
                // differs in case too.
                let key = crate::util::match_key(part);
                let named = |kid: &&u64| folder_name.get(*kid).map(|n| (**kid, n));
                let same_key = kids
                    .iter()
                    .filter_map(|kid| named(&kid))
                    .filter(|(_, n)| crate::util::match_key(n) == key)
                    .min_by_key(|(id, n)| (crate::util::composed(n) != n.as_str(), *id))
                    .map(|(id, _)| id);
                let lower = key.to_lowercase();
                let fuzzy = same_key.or_else(|| {
                    kids.iter().find_map(|kid| {
                        folder_name.get(kid).and_then(|name| {
                            if crate::util::match_key(name).to_lowercase() == lower {
                                Some(*kid)
                            } else {
                                None
                            }
                        })
                    })
                });
                match fuzzy {
                    Some(id) => current = id,
                    None => {
                        return Err(O2Error::NotFound(format!(
                            "Folder '{}' not found. Try `o2cloud ls` to browse from root.",
                            part
                        )));
                    }
                }
            }
        }
    }

    Ok(current)
}

fn resolve_path(
    folder_id: u64,
    folder_name: &HashMap<u64, String>,
    folders: &[crate::api::FolderEntry],
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = folder_id;
    let mut seen = std::collections::HashSet::new();
    loop {
        if !seen.insert(cur) {
            break;
        }
        if let Some(name) = folder_name.get(&cur) {
            if name == "/" {
                break;
            }
            parts.push(name.clone());
        }
        cur = folders
            .iter()
            .find(|f| f.id == cur)
            .map(|f| f.parentid)
            .unwrap_or(0);
        if cur == 0 {
            break;
        }
    }
    parts.reverse();
    if parts.is_empty() {
        "/".into()
    } else {
        format!("/{}", parts.join("/"))
    }
}

// ------------------------------------------------------------------
// Upload
// ------------------------------------------------------------------

/// Largest file O2 Cloud takes in one upload: the server announces it as
/// `sapi.upload.max-size-in-mb` (4096) in `/sapi/system/information`.
/// Larger files go up in parts of `DEFAULT_PART_SIZE`, which leaves a
/// margin in case the limit counts the whole request, not just the file.
const MAX_UPLOAD_MB: u64 = 4096;
pub const DEFAULT_PART_SIZE: u64 = (MAX_UPLOAD_MB - 96) * 1024 * 1024;

/// Most parts a file is split into (`name.001` … `name.999`).
const MAX_PARTS: u64 = 999;

/// Options shared by `upload`, `upload-dir` and `upload-zip`.
#[derive(Clone)]
pub struct UploadOptions {
    /// Don't upload a file (or part) the target folder already has with
    /// the same name and size, so an interrupted upload can be resumed.
    pub skip_existing: bool,
    /// How many files `upload-dir` sends at the same time.
    pub jobs: usize,
    /// Files larger than this go up in parts of (at most) this size,
    /// named `name.001`, `name.002`, … (the 7-Zip / HJSplit convention,
    /// so `cat name.0* > name` joins them too); `download name` joins
    /// them. At least 2.
    pub part_size: u64,
    /// `upload-dir --update`: also upload the files that changed locally
    /// (see `decide`), replacing the cloud's copy.
    pub update: bool,
    /// `upload-dir --dry-run`: only say what would be done.
    pub dry_run: bool,
    /// What to do with a file the cloud has under the same name but with
    /// another size (see `OnConflict`).
    pub on_conflict: OnConflict,
    /// `upload-dir --delete`: move to the trash the extra copies of a file
    /// the folder has more than once under its name, all alike and like
    /// the local file (see `extra_file_copies`). Otherwise only said.
    pub trash_duplicates: bool,
    /// Files never taken for an upload of this run that wasn't answered
    /// (see `await_landed`): the old copies a replacement replaces.
    pub not_these: Vec<u64>,
}

/// What to do when the target folder already has a file of that name with
/// another size. A file there with the same name and size is always
/// skipped, except with `Duplicate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum OnConflict {
    /// Ask for each one (at a terminal; the default there).
    Ask,
    /// Leave the cloud's copy alone.
    Skip,
    /// Replace the cloud's copy with the local file (the old one goes to
    /// the trash once the new one is up).
    Overwrite,
    /// Don't upload it, and report it: exit code 5 with the details of
    /// both copies (the default without a terminal, e.g. for apps).
    Fail,
    /// Upload everything anyway, as before 1.0: O2 Cloud keeps both,
    /// naming the new one `name (1)`; files already there are uploaded
    /// again too.
    Duplicate,
}

/// Whether there is someone at a terminal to ask: stdin and stderr are
/// both terminals (with stderr in a log file, the question wouldn't be
/// seen).
pub fn can_ask() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// An answer to `ask_conflict`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Once(OnConflict),
    All(OnConflict),
    Quit,
}

/// Ask what to do with `local` (`size` bytes, modified at `local_ms`),
/// which the cloud has with `cloud_size` bytes (modified at `cloud_ms`).
fn ask_conflict(
    local: &str,
    size: u64,
    local_ms: u64,
    cloud_size: u64,
    cloud_ms: Option<u64>,
) -> Answer {
    use std::io::{BufRead, Write};
    eprintln!("  ≠ {} is already in the cloud with another size:", local);
    eprintln!(
        "      cloud: {:>10}  modified {}",
        format_size(cloud_size),
        format_date(cloud_ms)
    );
    eprintln!(
        "      local: {:>10}  modified {}",
        format_size(size),
        format_date(Some(local_ms))
    );
    let stdin = std::io::stdin();
    loop {
        eprint!("    [o]verwrite, [s]kip, overwrite [a]ll, skip a[l]l, [q]uit? ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
            return Answer::Quit;
        }
        match line.trim().to_lowercase().as_str() {
            "o" | "overwrite" => return Answer::Once(OnConflict::Overwrite),
            "s" | "skip" => return Answer::Once(OnConflict::Skip),
            "a" | "all" => return Answer::All(OnConflict::Overwrite),
            "l" => return Answer::All(OnConflict::Skip),
            "q" | "quit" => return Answer::Quit,
            _ => {}
        }
    }
}

/// How much newer a local file must be than the cloud's copy to count as
/// changed: filesystems like FAT keep times to 2 seconds.
const MODIFY_WINDOW_MS: u64 = 2000;

/// How long `upload-dir` waits, before deciding what to upload, for files
/// uploaded moments ago to show up in the listing (they take 10–60 s).
const SETTLE_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// What `upload-dir` does with one local file, given what the cloud has.
#[derive(Debug, Clone, PartialEq)]
enum Decision {
    /// Not in the cloud (or its folder doesn't exist yet): upload it.
    New,
    /// In the cloud with the same size, and not newer locally.
    Unchanged,
    /// Older locally than the cloud's copy (`cloud`: its IDs): left alone.
    Older { cloud: Vec<u64> },
    /// Changed locally (another size, or newer): with `--update`, upload
    /// it and move these cloud files (the old version) to the trash.
    Changed { old: Vec<u64> },
    /// Another version in the cloud under the names the upload would
    /// take, without `--update`: left alone rather than uploaded as
    /// `name (1)`. `cloud`: the cloud file's ID, or its parts' IDs in
    /// order (`parts`).
    Differs {
        cloud: Vec<u64>,
        parts: bool,
        size: u64,
    },
    /// Some of its parts are in the cloud: upload the rest.
    Resume,
}

impl Decision {
    /// The word for `--json` (`--dry-run` uses the same ones).
    fn label(&self) -> &'static str {
        match self {
            Decision::New => "upload",
            Decision::Unchanged => "unchanged",
            Decision::Older { .. } => "older",
            Decision::Changed { .. } => "update",
            Decision::Differs { .. } => "differs",
            Decision::Resume => "resume",
        }
    }
}

/// A file's modification time as O2 Cloud stores it (whole seconds, in
/// Unix ms; before 1970 is 0, after 9999 the end of 9999).
fn mtime_ms(t: std::time::SystemTime) -> u64 {
    const END_OF_9999: u64 = 253_402_300_799;
    t.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        .min(END_OF_9999)
        * 1000
}

/// Decide what to do with the local file `name` (`size` bytes, modified
/// at `local_ms`) for the cloud folder `folder` (`None` if it doesn't
/// exist yet). `mdates` has the cloud files' `modificationdate` by ID.
///
/// What the cloud has under the name counts whether it is one file or in
/// parts (`name.001`…), so a file that crossed the part size is replaced
/// too. A file of another size counts as changed only if it isn't older
/// locally: `--update` never puts an older version over a newer one.
/// Without `--skip-existing` everything is uploaded, as `upload-dir` does
/// then; without `--update`, a file of the same size is `Unchanged`
/// whatever its date, and another version (whole or in parts, also when
/// the file crossed the part size) is `Differs`: left alone, since
/// uploading it would leave two versions in the cloud, or a `name (1)`
/// copy. `local_names` are the files next to this one locally: a
/// `name.NNN` among them is never taken for a part of `name`.
#[allow(clippy::too_many_arguments)]
fn decide(
    name: &str,
    size: u64,
    local_ms: u64,
    folder: Option<u64>,
    existing: &ExistingFiles,
    mdates: &HashMap<u64, u64>,
    local_names: &HashSet<String>,
    opts: &UploadOptions,
) -> Decision {
    let Some(folder) = folder else {
        return Decision::New;
    };
    if !opts.skip_existing {
        return Decision::New;
    }
    let Ok(pieces) = upload_pieces(name, size, opts.part_size) else {
        return Decision::New;
    };
    // The whole file and its parts in the cloud, by part number.
    let whole: Vec<(u64, u64)> = existing
        .get(&(folder, name.to_string()))
        .cloned()
        .unwrap_or_default();
    // A `name.NNN` that is also a local file next to this one is that
    // file, not a part of this one.
    let parts: Vec<(usize, &Vec<(u64, u64)>)> = existing
        .parts_of(folder, name)
        .into_iter()
        .filter(|(n, _)| !local_names.contains(&crate::util::match_key(&part_name(name, *n))))
        .collect();
    if whole.is_empty() && parts.is_empty() {
        return Decision::New;
    }
    let mut all: Vec<u64> = whole.iter().map(|(_, id)| *id).collect();
    all.extend(parts.iter().flat_map(|(_, f)| f.iter().map(|(_, id)| *id)));
    // The cloud copy that stands for the file: the whole one, or part 1.
    let main_id = if pieces.len() == 1 {
        whole.iter().map(|(_, id)| *id).min()
    } else {
        parts
            .first()
            .and_then(|(_, f)| f.iter().map(|(_, id)| *id).min())
    }
    .or_else(|| whole.iter().map(|(_, id)| *id).min())
    .or_else(|| {
        parts
            .first()
            .and_then(|(_, f)| f.first())
            .map(|(_, id)| *id)
    });
    let cloud_ms = main_id.and_then(|id| mdates.get(&id).copied());
    let older = cloud_ms.is_some_and(|c| local_ms + MODIFY_WINDOW_MS < c);
    let newer = cloud_ms.is_some_and(|c| local_ms > c + MODIFY_WINDOW_MS);
    let older_ids = || main_id.into_iter().collect::<Vec<_>>();
    // Another version: replaced with --update, unless older locally.
    let other_version = || {
        if opts.on_conflict == OnConflict::Overwrite {
            return Decision::Changed { old: all.clone() };
        }
        if !opts.update {
            // The cloud's copy: the whole file, or its parts in order.
            return if !whole.is_empty() && (pieces.len() == 1 || parts.is_empty()) {
                Decision::Differs {
                    cloud: whole.iter().map(|(_, id)| *id).min().into_iter().collect(),
                    parts: false,
                    size: whole
                        .iter()
                        .min_by_key(|(_, id)| *id)
                        .map_or(0, |(s, _)| *s),
                }
            } else {
                Decision::Differs {
                    cloud: parts
                        .iter()
                        .filter_map(|(_, f)| f.iter().map(|(_, id)| *id).min())
                        .collect(),
                    parts: true,
                    size: parts
                        .iter()
                        .filter_map(|(_, f)| f.iter().min_by_key(|(_, id)| *id))
                        .map(|(s, _)| *s)
                        .sum(),
                }
            };
        }
        if older {
            Decision::Older { cloud: older_ids() }
        } else {
            Decision::Changed { old: all.clone() }
        }
    };
    // The same size: by date.
    // --on-conflict overwrite asks for the local version: one changed
    // without changing size (a container, a database) counts too.
    let replaces_newer = opts.update || opts.on_conflict == OnConflict::Overwrite;
    let same_size = || {
        if newer && replaces_newer {
            Decision::Changed { old: all.clone() }
        } else if older && opts.update {
            Decision::Older { cloud: older_ids() }
        } else {
            Decision::Unchanged
        }
    };

    if pieces.len() == 1 {
        let same = whole.iter().any(|(s, _)| *s == size);
        return if same && parts.is_empty() {
            same_size()
        } else if same {
            // Plus stray parts: only --update tidies them away.
            match same_size() {
                Decision::Unchanged if opts.update => Decision::Changed { old: all.clone() },
                d => d,
            }
        } else {
            other_version()
        };
    }
    // All there with their size; a part there more than once counts if
    // every copy is of its size and they all have one date (#69).
    let complete = whole.is_empty()
        && parts_complete(name, &pieces, folder, existing)
        && parts.iter().all(|(_, f)| {
            let first = f.first().and_then(|(_, id)| mdates.get(id));
            f.iter().all(|(_, id)| mdates.get(id) == first)
        });
    if complete {
        same_size()
    } else if whole.is_empty()
        && check_existing_parts(name, &pieces, folder, existing, true, Some(local_ms)).is_ok()
    {
        Decision::Resume
    } else {
        other_version()
    }
}

/// Files already in the cloud, by (folder ID, name): their sizes and IDs;
/// with an index of the parts (`name.001`…) by the name they're parts
/// of, so finding a file's parts doesn't go through every file.
#[derive(Default)]
struct ExistingFiles {
    files: HashMap<(u64, String), Vec<(u64, u64)>>,
    parts: HashMap<(u64, String), std::collections::BTreeSet<usize>>,
    /// Each file's `modificationdate` (Unix ms), where O2 gave it.
    dates: HashMap<u64, u64>,
    /// The names in each folder (a whole file's, a set of parts' base) by
    /// `match_key`, each with its lowest ID: those that differ only in how
    /// their accents are encoded (#84).
    spellings: HashMap<(u64, String), HashMap<String, u64>>,
}

/// What the server calls a second upload of `name`: `a (1).txt`.
fn duplicate_name(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{} (1).{}", stem, ext),
        _ => format!("{} (1)", name),
    }
}

/// `name.001` → (`name`, 1).
fn split_part_name(name: &str) -> Option<(&str, usize)> {
    let base = name.get(..name.len().checked_sub(4)?)?;
    part_number(base, name)
        .filter(|_| !base.is_empty())
        .map(|n| (base, n))
}

impl ExistingFiles {
    fn new() -> Self {
        Self::default()
    }

    /// Names are compared as O2 Cloud stores them (see `o2_name`): a local
    /// `a 😀.txt` is the cloud's `a .txt`.
    fn get(&self, key: &(u64, String)) -> Option<&Vec<(u64, u64)>> {
        self.files.get(&(key.0, o2_name(&key.1).into_owned()))
    }

    fn add(&mut self, folder: u64, name: String, size: u64, id: u64) {
        let name = o2_name(&name).into_owned();
        let mut spelled = |spelling: &str| {
            let lowest = self
                .spellings
                .entry((folder, crate::util::match_key(spelling)))
                .or_default()
                .entry(spelling.to_string())
                .or_insert(id);
            *lowest = (*lowest).min(id);
        };
        spelled(&name);
        if let Some((base, n)) = split_part_name(&name) {
            spelled(base);
            self.parts
                .entry((folder, base.to_string()))
                .or_default()
                .insert(n);
        }
        self.files
            .entry((folder, name))
            .or_default()
            .push((size, id));
    }

    #[cfg(test)]
    fn insert(&mut self, key: (u64, String), found: Vec<(u64, u64)>) {
        self.remove(&key);
        for (size, id) in found {
            self.add(key.0, key.1.clone(), size, id);
        }
    }

    #[cfg(test)]
    fn remove(&mut self, key: &(u64, String)) {
        let key = &(key.0, o2_name(&key.1).into_owned());
        if self.files.remove(key).is_some() {
            if let Some((base, n)) = split_part_name(&key.1) {
                if let Some(set) = self.parts.get_mut(&(key.0, base.to_string())) {
                    set.remove(&n);
                }
            }
        }
    }

    /// Whether the cloud file `id` can be a piece of the local file
    /// modified at `local_ms`: its date is the local one (pieces are
    /// uploaded with it), within `MODIFY_WINDOW_MS`. Without either date
    /// it can't be told apart, and counts.
    fn same_date(&self, id: u64, local_ms: Option<u64>) -> bool {
        match (local_ms, self.dates.get(&id)) {
            (Some(local), Some(&cloud)) => local.abs_diff(cloud) <= MODIFY_WINDOW_MS,
            _ => true,
        }
    }

    /// The name to give the local file `name` in `folder` (`None`: a
    /// folder not there yet): the cloud's, if it has the file (whole or in
    /// parts) under a name that differs only in how its accents are encoded
    /// (macOS's decomposed `é` against a composed one, #84), so it is
    /// matched, replaced and resumed under that name; else its own,
    /// composed, as Windows, phones and the website send it. If the cloud
    /// has it under its very name, that one; if under several spellings,
    /// the composed one, then the oldest. With `exact` (a local sibling's
    /// name differs from it only so), its own, as it is.
    fn spelling(&self, folder: Option<u64>, name: &str, exact: bool) -> String {
        if exact {
            return name.to_string();
        }
        let found = folder.and_then(|f| self.spellings.get(&(f, crate::util::match_key(name))));
        let Some(found) = found else {
            return crate::util::composed(name).into_owned();
        };
        if found.contains_key(&*o2_name(name)) {
            return name.to_string();
        }
        found
            .iter()
            .min_by_key(|(s, id)| (crate::util::composed(s) != s.as_str(), **id, s.as_str()))
            .map(|(s, _)| s.clone())
            .unwrap_or_else(|| name.to_string())
    }

    /// The parts of `name` in `folder`, by part number.
    fn parts_of(&self, folder: u64, name: &str) -> Vec<(usize, &Vec<(u64, u64)>)> {
        let name = &*o2_name(name);
        let Some(numbers) = self.parts.get(&(folder, name.to_string())) else {
            return Vec::new();
        };
        numbers
            .iter()
            .filter_map(|&n| {
                self.files
                    .get(&(folder, part_name(name, n)))
                    .map(|f| (n, f))
            })
            .collect()
    }
}

fn existing_files(media: &[crate::api::MediaItem]) -> ExistingFiles {
    let mut existing = ExistingFiles::new();
    for m in media {
        if let (Some(folder), Some(name)) = (m.folderid, m.name.clone()) {
            existing.add(folder, name, m.size.unwrap_or(0), m.id);
            if let Some(date) = m.modificationdate {
                existing.dates.insert(m.id, date);
            }
        }
    }
    existing
}

/// The pieces a file of `size` bytes is uploaded as: `(name, offset,
/// length)`. One piece under the file's own name if it fits in
/// `part_size`, else `name.001`, `name.002`, …
///
/// The last part is always smaller than the others: that is how
/// `download` tells a complete set from one whose last parts are missing
/// (an upload cut short, or parts not listed yet). For a size that is an
/// exact multiple of `part_size`, the parts are made a little smaller.
fn upload_pieces(
    name: &str,
    size: u64,
    part_size: u64,
) -> Result<Vec<(String, u64, u64)>, O2Error> {
    if size <= part_size {
        return Ok(vec![(name.to_string(), 0, size)]);
    }
    let mut part = part_size;
    while size.is_multiple_of(part) && part > 2 {
        part -= 1;
    }
    let count = size.div_ceil(part);
    // The parts are named `name.001`…, 4 bytes longer than the file.
    if let Some(reason) = crate::api::file_name_problem(&part_name(name, 1)) {
        return Err(O2Error::Invalid(format!(
            "{} goes up in parts, and their names are too long: {}",
            name, reason
        )));
    }
    if count > MAX_PARTS {
        return Err(O2Error::Invalid(format!(
            "{} would need {} parts; the most is {}",
            name, count, MAX_PARTS
        )));
    }
    Ok((0..count)
        .map(|i| {
            let offset = i * part;
            let len = part.min(size - offset);
            (part_name(name, i as usize + 1), offset, len)
        })
        .collect())
}

/// Name of part `n` (1-based) of a split file.
fn part_name(name: &str, n: usize) -> String {
    format!("{}.{:03}", name, n)
}

/// The part number of `candidate` if it is a part of `base`
/// (`base.001` … `base.999`).
fn part_number(base: &str, candidate: &str) -> Option<usize> {
    candidate
        .strip_prefix(base)?
        .strip_prefix('.')
        .filter(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|&n| n > 0)
}

/// Check the parts of `name` already in `folder_id` before uploading
/// `pieces` there. Without `skip_existing`, any part there is refused:
/// mixing them with the new ones would join two different files. With
/// it, the parts there must be ones this file would upload (same number
/// and size), so the upload resumes.
fn check_existing_parts(
    name: &str,
    pieces: &[(String, u64, u64)],
    folder_id: u64,
    existing: &ExistingFiles,
    skip_existing: bool,
    local_ms: Option<u64>,
) -> Result<(), O2Error> {
    let there = existing.parts_of(folder_id, name);
    if there.is_empty() {
        return Ok(());
    }
    if !skip_existing {
        return Err(O2Error::Conflict(format!(
            "this folder already has parts of a file named {} ({}): delete them \
             first (with --on-conflict duplicate, parts already there aren't resumed)",
            name,
            part_name(name, there[0].0)
        )));
    }
    for (n, found) in there {
        // Of the same size and date: every part but the last has the
        // same size whatever the file holds, so a part of an earlier
        // version would otherwise be taken and joined with the new ones.
        // A part there more than once (a run cut between sending it and
        // O2 Cloud listing it sends it again) fits if every copy does:
        // they are copies of the same part (#69).
        let fits = pieces.get(n - 1).is_some_and(|(_, _, len)| {
            !found.is_empty()
                && found
                    .iter()
                    .all(|(size, id)| size == len && existing.same_date(*id, local_ms))
        });
        if !fits {
            let part = part_name(name, n);
            return Err(O2Error::Conflict(if found.len() > 1 {
                let ids: Vec<String> = found.iter().map(|(_, id)| id.to_string()).collect();
                format!(
                    "{} is in this folder {} times (IDs {}), and not all of them match \
                     this file; move the ones that don't to the trash (`o2cloud rm <id>`)",
                    part,
                    found.len(),
                    ids.join(", ")
                )
            } else {
                format!(
                    "the parts of {} already in this folder don't match this file \
                     ({} differs); delete them first",
                    name, part
                )
            }));
        }
    }
    Ok(())
}

/// When the parts of `name` there can't be resumed because one of them is
/// there more than once and its copies aren't all of this file: the
/// message naming that part and the copies' IDs, so the user can trash the
/// wrong ones, rather than "another size", whose `overwrite` would replace
/// every part (#69).
fn repeated_parts_problem(
    name: &str,
    size: u64,
    local_ms: u64,
    folder_id: u64,
    existing: &ExistingFiles,
    opts: &UploadOptions,
) -> Option<String> {
    let pieces = upload_pieces(name, size, opts.part_size).ok()?;
    let there = existing.parts_of(folder_id, name);
    if pieces.len() < 2 || !there.iter().any(|(_, found)| found.len() > 1) {
        return None;
    }
    check_existing_parts(name, &pieces, folder_id, existing, true, Some(local_ms))
        .err()
        .map(|e| e.to_string())
        .filter(|message| message.contains(" times (IDs "))
}

/// Whether every part `pieces` would upload is in `folder_id` with its
/// size (each copy of it, if it is there more than once): the file is up.
fn parts_complete(
    name: &str,
    pieces: &[(String, u64, u64)],
    folder_id: u64,
    existing: &ExistingFiles,
) -> bool {
    let there = existing.parts_of(folder_id, name);
    there.len() == pieces.len()
        && there.iter().all(|(n, found)| {
            pieces.get(n - 1).is_some_and(|(_, _, len)| {
                !found.is_empty() && found.iter().all(|(size, _)| size == len)
            })
        })
}

/// The extra copies of the parts of `name` in `folder_id` that are there
/// more than once with the right size: all but the oldest of each.
fn extra_part_copies(
    name: &str,
    pieces: &[(String, u64, u64)],
    folder_id: u64,
    existing: &ExistingFiles,
) -> Vec<u64> {
    let mut extra = Vec::new();
    for (n, found) in existing.parts_of(folder_id, name) {
        let Some((_, _, len)) = pieces.get(n - 1) else {
            continue;
        };
        if found.len() > 1 && found.iter().all(|(size, _)| size == len) {
            let keep = found.iter().map(|(_, id)| *id).min();
            extra.extend(
                found
                    .iter()
                    .map(|(_, id)| *id)
                    .filter(|id| Some(*id) != keep),
            );
        }
    }
    extra.sort_unstable();
    extra
}

/// Move to the trash the extra copies (`extra`) of the parts of `name`,
/// once a fresh listing of the folder (not the cache: a copy may already
/// be gone) shows each of them next to the copy kept, with its size and
/// date. Returns the IDs trashed; a failure is only said, as the upload
/// itself went well.
async fn trash_extra_part_copies(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    name: &str,
    pieces: &[(String, u64, u64)],
    extra: &[u64],
) -> Vec<u64> {
    let media = match client.get_folder_media(folder_id, auth).await {
        Ok(media) => media,
        Err(e) => {
            crate::warn!(
                "  ⚠ {}: couldn't check its parts that are there twice ({}); left as they are",
                name,
                e
            );
            return Vec::new();
        }
    };
    let (confirmed, listed) = confirm_extra_copies(name, pieces, folder_id, extra, &media);
    crate::log::debug(
        "parts",
        "extra copies of parts: checked",
        serde_json::json!({ "name": name, "extra": extra, "confirmed": confirmed, "listed": listed }),
    );
    if confirmed.is_empty() && !listed.is_empty() {
        // Listed, but not with the date of the copy kept: maybe not copies
        // of one part. Left for the user, as running again won't change it.
        crate::warn!(
            "  ⚠ {}: some of its parts are in the folder twice (ids: {}) with other dates \
             than the copy kept, so they may not be the same part: left as they are; check \
             them and move the wrong one to the trash with `o2cloud rm <id>`",
            name,
            listed
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        return Vec::new();
    }
    if confirmed.is_empty() {
        // Not listed yet (O2 Cloud's folder listing lags behind uploads):
        // nothing is trashed on a guess.
        crate::warn!(
            "  ⚠ {}: some of its parts are in the folder twice (ids: {}), but O2 Cloud \
             doesn't list them yet to check: left as they are. Running the command again \
             later moves the extra copies to the trash",
            name,
            extra
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        return Vec::new();
    }
    match delete_files_skipping_trashed_or_one(client, auth, &confirmed).await {
        Ok(()) => {
            crate::warn!(
                "  ⚠ {}: some of its parts were in the folder twice (a run cut short sent \
                 them again); the extra copies went to the trash (ids: {})",
                name,
                confirmed
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            confirmed
        }
        Err(e) => {
            crate::warn!(
                "  ⚠ {}: some of its parts are in the folder twice (ids: {}); moving the extra \
                 copies to the trash failed ({}), so do it with `o2cloud rm <id>`",
                name,
                confirmed
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                e
            );
            Vec::new()
        }
    }
}

/// Of `extra` (copies of parts of `name` the cache had there twice), those
/// a fresh listing of the folder (`media`) shows next to the copy kept,
/// with its size and date, so they can go to the trash; and those it
/// lists at all.
fn confirm_extra_copies(
    name: &str,
    pieces: &[(String, u64, u64)],
    folder_id: u64,
    extra: &[u64],
    media: &[crate::api::MediaItem],
) -> (Vec<u64>, Vec<u64>) {
    let fresh = existing_files(media);
    let date = |id: &u64| {
        media
            .iter()
            .find(|m| m.id == *id)
            .and_then(|m| m.modificationdate)
    };
    let confirmed = extra_part_copies(name, pieces, folder_id, &fresh)
        .into_iter()
        .filter(|id| extra.contains(id))
        .filter(|id| {
            existing_kept_copy(name, folder_id, &fresh, *id)
                .is_some_and(|kept| date(&kept).is_some() && date(&kept) == date(id))
        })
        .collect();
    let listed = extra
        .iter()
        .copied()
        .filter(|id| media.iter().any(|m| m.id == *id))
        .collect();
    (confirmed, listed)
}

/// The copy kept of the part that `extra` is a copy of: the oldest one.
fn existing_kept_copy(
    name: &str,
    folder_id: u64,
    existing: &ExistingFiles,
    extra: u64,
) -> Option<u64> {
    existing
        .parts_of(folder_id, name)
        .into_iter()
        .map(|(_, found)| found)
        .find(|found| found.iter().any(|(_, id)| *id == extra))
        .and_then(|found| found.iter().map(|(_, id)| *id).min())
        .filter(|kept| *kept != extra)
}

/// The extra copies of the file `name` that `folder_id` has more than
/// once under that very name (O2 Cloud keeps two uploads sent at the same
/// time so, #70): all but the oldest, if every copy is of the local
/// file's `size` and has one date (`modificationdate`, which uploads set
/// to the local file's) within `MODIFY_WINDOW_MS` of `local_ms`. Copies
/// that differ in any of that, or without a date, are none: they may be
/// different files. O2 Cloud keeps no hash, so these are as alike as it
/// can tell, and each is like a file the user still has.
fn extra_file_copies(
    name: &str,
    folder_id: u64,
    size: u64,
    local_ms: Option<u64>,
    existing: &ExistingFiles,
) -> Vec<u64> {
    let (Some(local), Some(found)) = (local_ms, existing.get(&(folder_id, name.to_string())))
    else {
        return Vec::new();
    };
    let date = |id: &u64| existing.dates.get(id).copied();
    let first = found.first().and_then(|(_, id)| date(id));
    // One date for all, which is there (no date on any: none).
    let alike = found.iter().all(|(s, id)| *s == size && date(id) == first);
    if !alike || first.is_none_or(|d| d.abs_diff(local) > MODIFY_WINDOW_MS) {
        return Vec::new();
    }
    let keep = found.iter().map(|(_, id)| *id).min();
    let mut extra: Vec<u64> = found
        .iter()
        .map(|(_, id)| *id)
        .filter(|id| Some(*id) != keep)
        .collect();
    extra.sort_unstable();
    extra
}

/// Of `extra` (copies of the file `name` the cache had there more than
/// once), those a fresh listing of the folder (`media`) still shows as
/// extra copies (`extra_file_copies`) next to the one kept, with its
/// creation date too; and those it lists at all.
fn confirm_extra_file_copies(
    name: &str,
    folder_id: u64,
    size: u64,
    local_ms: Option<u64>,
    extra: &[u64],
    media: &[crate::api::MediaItem],
) -> (Vec<u64>, Vec<u64>) {
    let fresh = existing_files(media);
    let created = |id: u64| {
        media
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| m.creationdate)
    };
    // Every copy with one creation date, which is there: else none.
    let found = fresh
        .get(&(folder_id, name.to_string()))
        .cloned()
        .unwrap_or_default();
    let first = found.first().and_then(|(_, id)| created(*id));
    let alike = first.is_some() && found.iter().all(|(_, id)| created(*id) == first);
    let confirmed = if alike {
        extra_file_copies(name, folder_id, size, local_ms, &fresh)
            .into_iter()
            .filter(|id| extra.contains(id))
            .collect()
    } else {
        Vec::new()
    };
    let listed = extra
        .iter()
        .copied()
        .filter(|id| media.iter().any(|m| m.id == *id))
        .collect();
    (confirmed, listed)
}

/// The files in `folder_id` as the server lists them now (not the cache),
/// once per folder for the run: to confirm the extra copies of the files
/// there (see `trash_extra_file_copies`) without listing a large folder
/// again for each. One taken before a copy shows up only leaves it for
/// the next run.
async fn fresh_folder_listing(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
) -> Result<std::sync::Arc<Vec<crate::api::MediaItem>>, O2Error> {
    type Listings = HashMap<u64, std::sync::Arc<Vec<crate::api::MediaItem>>>;
    static LISTINGS: std::sync::OnceLock<tokio::sync::Mutex<Listings>> = std::sync::OnceLock::new();
    // Held while listing: with -j, files of one folder wait for its
    // listing rather than each asking for it.
    let mut listings = LISTINGS
        .get_or_init(|| tokio::sync::Mutex::new(HashMap::new()))
        .lock()
        .await;
    if let Some(media) = listings.get(&folder_id) {
        return Ok(media.clone());
    }
    let media = std::sync::Arc::new(client.get_folder_media(folder_id, auth).await?);
    listings.insert(folder_id, media.clone());
    Ok(media)
}

/// Move to the trash the extra copies (`extra`) of the file `name`, once a
/// fresh listing of the folder (not the cache) confirms them (see
/// `confirm_extra_file_copies`). Returns the IDs trashed; a failure is
/// only said.
async fn trash_extra_file_copies(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    name: &str,
    size: u64,
    local_ms: Option<u64>,
    extra: &[u64],
) -> Vec<u64> {
    let ids = |ids: &[u64]| {
        ids.iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let media = match fresh_folder_listing(client, auth, folder_id).await {
        Ok(media) => media,
        Err(e) => {
            crate::warn!(
                "  ⚠ {}: couldn't check its other copies in the folder ({}); left as they are",
                name,
                e
            );
            return Vec::new();
        }
    };
    let (confirmed, listed) =
        confirm_extra_file_copies(name, folder_id, size, local_ms, extra, &media);
    crate::log::debug(
        "duplicates",
        "extra copies of a file: checked",
        serde_json::json!({ "name": name, "extra": extra, "confirmed": confirmed, "listed": listed }),
    );
    if confirmed.is_empty() && !listed.is_empty() {
        crate::warn!(
            "  ⚠ {}: it's in the folder more than once (ids: {}), but not all alike now: left \
             as they are; check them and move the extra ones to the trash with `o2cloud rm <id>`",
            name,
            ids(&listed)
        );
        return Vec::new();
    }
    if confirmed.is_empty() {
        crate::warn!(
            "  ⚠ {}: it's in the folder more than once (ids: {}), but O2 Cloud doesn't list them \
             yet to check: left as they are. Running the command again later moves the extra \
             copies to the trash",
            name,
            ids(extra)
        );
        return Vec::new();
    }
    match delete_files_skipping_trashed_or_one(client, auth, &confirmed).await {
        Ok(()) => {
            crate::warn!(
                "  🗑 {}: it was in the folder more than once, all alike; the extra copies went \
                 to the trash (ids: {})",
                name,
                ids(&confirmed)
            );
            confirmed
        }
        Err(e) => {
            crate::warn!(
                "  ⚠ {}: it's in the folder more than once (ids: {}); moving the extra copies to \
                 the trash failed ({}), so do it with `o2cloud rm <id>`",
                name,
                ids(&confirmed),
                e
            );
            Vec::new()
        }
    }
}

/// Move `ids` to the trash, skipping any already there.
async fn delete_files_skipping_trashed_or_one(
    client: &O2Client,
    auth: &AuthConfig,
    ids: &[u64],
) -> Result<(), O2Error> {
    match client.delete_files(ids, auth).await {
        Err(e) if is_sapi_code(&e, "MED-1022") => {
            delete_files_skipping_trashed(client, auth, ids).await
        }
        other => other,
    }
}

/// Warn about the files and folders under `local_dir` (in `entries`) whose
/// names O2 Cloud changes in a way that keeps them from being found again
/// (`o2_renamed`): each run sends them again, and O2 Cloud keeps a
/// `name (1)` copy. Files: one line, each at -v; folders, a whole tree
/// each time: each. Files in parts (of `part_size`) are left out: their
/// parts' names (`"a.iso".001`) are kept as they are.
fn renamed_by_o2_warnings(local_dir: &Path, entries: &[(PathBuf, bool)], part_size: u64) {
    if let Some(name) = local_dir
        .canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
    {
        if let Some(stored) = crate::util::o2_renamed(&name, true) {
            crate::warn!(
                "  ⚠ {}/: O2 Cloud keeps it as {}/, so each run makes a new copy of the folder; \
                 rename it to {}",
                name,
                stored,
                crate::util::o2_steady_name(&name, true).unwrap_or_default()
            );
        }
    }
    let mut files = Vec::new();
    for (path, is_dir) in entries {
        if path == local_dir {
            continue;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let Some(stored) = crate::util::o2_renamed(&name, *is_dir) else {
            continue;
        };
        let shown = local_path_in(local_dir, path);
        if *is_dir {
            crate::warn!(
                "  ⚠ {}/: O2 Cloud keeps it as {}/, so each run uploads it all again as a new \
                 copy; rename it with `o2cloud fix --apply {}`",
                shown,
                stored,
                crate::util::shell_arg(&local_dir.display().to_string())
            );
        } else if std::fs::metadata(path).map_or(true, |m| m.len() <= part_size) {
            files.push((shown, stored));
        }
    }
    // Each, as emoji are (#70), then what to do.
    for (shown, stored) in &files {
        crate::warn!(
            "  ⚠ {}: O2 Cloud keeps it as {}, so it isn't found again",
            shown,
            stored
        );
    }
    if !files.is_empty() {
        crate::warn!(
            "  ⚠ {} file(s) have names O2 Cloud changes (the quotes around them, a final dot), \
             so each run sends them again and O2 Cloud keeps another copy; rename them with \
             `o2cloud fix --apply {}`",
            files.len(),
            crate::util::shell_arg(&local_dir.display().to_string())
        );
    }
}

/// The warning for a file O2 Cloud will store under another name (it
/// drops emoji and similar characters), if it will.
fn stored_name_warning(name: &str) -> Option<String> {
    // Also the quotes around it or a final dot (said by `upload` and
    // `upload-dir` before): the name it is really kept as.
    let stored =
        crate::util::o2_renamed(name, false).map_or_else(|| o2_name(name), std::borrow::Cow::Owned);
    // No emoji, only the quotes or a dot: said already, not again.
    if crate::util::o2_renamed(name, false).is_some() && o2_name(name) == name {
        return None;
    }
    (stored != name).then(|| {
        format!(
            "  ⚠ {}: O2 Cloud drops emoji and similar characters from names; it is kept as {}",
            name, stored
        )
    })
}

/// The result of uploading one local file.
struct Uploaded {
    /// The media ID of each piece (one, or one per part), including
    /// pieces skipped because they were already there.
    ids: Vec<u64>,
    /// How many pieces went up in parts (0 if the file wasn't split).
    parts: usize,
    /// How many pieces were skipped (already in the folder).
    skipped: usize,
    /// Not uploaded: an empty image, which O2 Cloud rejects (see
    /// `is_empty_image`).
    empty: bool,
    /// The pieces sent this time, as sent: listings show them before the
    /// server does (see `cache::note_uploaded`).
    sent: Vec<crate::cache::CachedItem>,
    /// Extra copies of its parts (a part there twice), or of it under its
    /// name (see `extra_file_copies`), moved to the trash.
    trashed: Vec<u64>,
    /// Extra copies of it under its name, all alike, left in the folder
    /// (no `--delete`, or not confirmed): said by the caller.
    duplicates: Vec<u64>,
}

/// Image types O2 Cloud rejects when the file is empty (`MED-1050`, or
/// `MED-1000` for HEIC). Tested: it takes other empty files, including
/// `.heif`, `.avif`, `.svg`, `.bmp`, `.tif`, `.ico`, `.psd` and RAW.
const REJECTED_IF_EMPTY: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "heic"];

/// Whether a file `name` of `size` bytes is an empty image O2 Cloud
/// would reject, so it isn't sent.
fn is_empty_image(name: &str, size: u64) -> bool {
    size == 0
        && Path::new(name).extension().is_some_and(|e| {
            REJECTED_IF_EMPTY.contains(&e.to_string_lossy().to_lowercase().as_str())
        })
}

/// Upload the local file `path` (`size` bytes) to `folder_id` as `name`,
/// in parts if it is larger than `opts.part_size`. `existing` must list
/// the folder's files if `opts.skip_existing` is set or the file is split
/// (see `needs_listing`): with `opts.skip_existing`, pieces already there
/// are skipped.
#[allow(clippy::too_many_arguments)]
async fn upload_local_file(
    client: &O2Client,
    auth: &AuthConfig,
    path: &Path,
    name: &str,
    size: u64,
    modified: Option<std::time::SystemTime>,
    folder_id: u64,
    existing: &ExistingFiles,
    opts: &UploadOptions,
    done: &mut Vec<u64>,
    label: Option<&str>,
) -> Result<Uploaded, O2Error> {
    let pieces = upload_pieces(name, size, opts.part_size)?;
    // How `-v` names a piece: `upload-dir` gives the path inside its
    // folder, so two files of one name in two folders can be told apart.
    let shown = |piece: &str| match (label, piece.strip_prefix(name)) {
        (Some(label), Some(suffix)) => format!("{label}{suffix}"),
        _ => piece.to_string(),
    };
    let split = pieces.len() > 1;
    // Said once, when something is sent: a file already there isn't
    // uploaded, and saying it then reads as if it were (#70).
    let mut rename_said = false;
    // All its parts already there with their size: up already, whatever
    // their date (as a whole file of the same size is). Only a partial set
    // must be of this very file to be resumed.
    let complete =
        split && opts.skip_existing && parts_complete(name, &pieces, folder_id, existing);
    let part_date =
        |m: Option<std::time::SystemTime>| if complete { None } else { m.map(mtime_ms) };
    if split {
        let local_ms = part_date(modified);
        check_existing_parts(
            name,
            &pieces,
            folder_id,
            existing,
            opts.skip_existing,
            local_ms,
        )?;
        crate::detail!(
            "  {} is larger than {}: uploading it in {} parts ({}.001 …)",
            name,
            format_size(opts.part_size),
            pieces.len(),
            name
        );
    }

    // The date sent with each piece (whole seconds), to know it again.
    let sent_time = modified.unwrap_or_else(std::time::SystemTime::now);
    let date_str = system_time_to_compact_iso(sent_time);
    let mut uploaded = Uploaded {
        ids: Vec::new(),
        parts: if split { pieces.len() } else { 0 },
        skipped: 0,
        empty: false,
        sent: Vec::new(),
        trashed: Vec::new(),
        duplicates: Vec::new(),
    };
    let to_ms = |t: std::time::SystemTime| {
        t.duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_millis() as u64)
    };
    let modified_ms = modified.and_then(to_ms);
    let now_ms = to_ms(std::time::SystemTime::now());
    for (i, (piece_name, offset, len)) in pieces.iter().enumerate() {
        let already = opts
            .skip_existing
            .then(|| existing.get(&(folder_id, piece_name.clone())))
            .flatten()
            .and_then(|found| {
                // The oldest, if a piece is there more than once (#69).
                found
                    .iter()
                    .filter(|(s, id)| {
                        s == len && (!split || existing.same_date(*id, part_date(modified)))
                    })
                    .min_by_key(|(_, id)| *id)
            });
        if let Some((_, id)) = already {
            crate::detail!(
                "  = {} is already there (id: {}), skipped",
                shown(piece_name),
                id
            );
            uploaded.ids.push(*id);
            uploaded.skipped += 1;
            crate::events::hash_gap();
            continue;
        }
        if !rename_said {
            rename_said = true;
            if let Some(warning) = stored_name_warning(name) {
                crate::warn!("{}", warning);
            }
        }
        if split {
            crate::detail!(
                "  → part {}/{}: {} ({})",
                i + 1,
                pieces.len(),
                piece_name,
                format_size(*len)
            );
        }
        let meta = UploadMeta {
            // A part on its own isn't a valid file of the original type.
            contenttype: if split {
                "application/octet-stream".to_string()
            } else {
                mime_type_from_name(name)
            },
            creationdate: date_str.clone(),
            folderid: folder_id,
            modificationdate: date_str.clone(),
            name: piece_name.clone(),
            size: *len,
        };
        // Metadata and contents in one request, streamed from disk
        let started = tokio::time::Instant::now();
        let outcome = match client.upload_file(&meta, path, *offset, auth).await {
            Ok(crate::api::UploadEnd::Stored(id)) => {
                ran_stored(id);
                Ok(id)
            }
            // Sent whole, but not answered: it may be stored all the same.
            Ok(crate::api::UploadEnd::Unanswered(e)) => {
                // Never one there before (of the name, or the server's
                // `name (1)` of it), one being replaced, nor one this run
                // stored for another file.
                let mut not_these: HashSet<u64> = opts.not_these.iter().copied().collect();
                not_these.extend(done.iter().copied());
                not_these.extend(uploaded.ids.iter().copied());
                not_these.extend(ran_stored_ids());
                let existing_named = |n: &str| {
                    existing
                        .get(&(folder_id, n.to_string()))
                        .into_iter()
                        .flatten()
                        .map(|(_, id)| *id)
                        .collect::<Vec<u64>>()
                };
                not_these.extend(existing_named(piece_name));
                not_these.extend(existing_named(&duplicate_name(piece_name)));
                let want = LandedWant {
                    folder: folder_id,
                    name: o2_name(piece_name).into_owned(),
                    // Where the server may name it `a (1).txt`.
                    renamed_too: !opts.skip_existing,
                    size: *len,
                    sent_ms: mtime_ms(sent_time),
                    not_these,
                };
                // A lost session goes on as the error (with what is up).
                match await_landed(client, auth, &want, started, &e).await {
                    Ok(Some(id)) => {
                        ran_stored(id);
                        Ok(id)
                    }
                    Ok(None) => Err(e),
                    Err(lost) => Err(lost),
                }
            }
            Err(e) => Err(e),
        };
        match outcome {
            Ok(id) => {
                uploaded.ids.push(id);
                done.push(id);
                uploaded.sent.push(crate::cache::CachedItem {
                    id,
                    // The name O2 Cloud keeps, not the one sent.
                    name: Some(o2_name(piece_name).into_owned()),
                    folderid: Some(folder_id),
                    size: Some(*len),
                    date: now_ms,
                    uploaded: now_ms,
                    creationdate: modified_ms.or(now_ms),
                    modificationdate: modified_ms.or(now_ms),
                });
            }
            // Say what is already up, so the upload can be resumed.
            Err(e) if split && !uploaded.ids.is_empty() => {
                let ids: Vec<String> = uploaded.ids.iter().map(u64::to_string).collect();
                let where_it_got = format!(
                    "part {}/{} of {} failed; parts 1–{} are in the cloud (ids: {}): run the \
                     same command again to resume",
                    i + 1,
                    pieces.len(),
                    name,
                    i,
                    ids.join(", ")
                );
                // What went wrong keeps its kind (session, network,
                // server), so the exit code and `retryable` say it.
                let keeps_kind =
                    matches!(e, O2Error::SessionExpired | O2Error::Http(_)) || e.exit_code() == 7;
                if keeps_kind {
                    crate::warn!("  ⚠ {}", where_it_got);
                    return Err(e);
                }
                return Err(e.map_message(|e| format!("{} — {}", e, where_it_got)));
            }
            Err(e) => return Err(explain_rejection(e, path)),
        }
    }
    // Already there, more than once under its name, all alike: the extra
    // copies go with `upload-dir --delete`, else they're said.
    if !split && opts.skip_existing && uploaded.skipped == 1 {
        // As `decide` reads the date: whole seconds, as uploads send it.
        let local_ms = modified.map(mtime_ms);
        let extra = extra_file_copies(name, folder_id, size, local_ms, existing);
        if !extra.is_empty() && opts.trash_duplicates {
            uploaded.trashed =
                trash_extra_file_copies(client, auth, folder_id, name, size, local_ms, &extra)
                    .await;
        }
        uploaded.duplicates = extra
            .into_iter()
            .filter(|id| !uploaded.trashed.contains(id))
            .collect();
        // Left without --delete (with it, `trash_extra_file_copies` says
        // why they were left).
        if !uploaded.duplicates.is_empty() && !opts.trash_duplicates {
            crate::warn!(
                "  ⚠ {}: it's in the folder {} times under that name, all alike; \
                 `o2cloud rm <id>` moves the extra copies to the trash (ids: {})",
                name,
                uploaded.duplicates.len() + 1,
                uploaded
                    .duplicates
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    if split && opts.skip_existing {
        let extra = extra_part_copies(name, &pieces, folder_id, existing);
        crate::log::debug(
            "parts",
            "extra copies of parts",
            serde_json::json!({ "name": name, "extra": extra }),
        );
        if !extra.is_empty() {
            uploaded.trashed =
                trash_extra_part_copies(client, auth, folder_id, name, &pieces, &extra).await;
        }
    }
    Ok(uploaded)
}

/// An upload that wasn't answered, to find it in its folder if it was
/// stored all the same.
struct LandedWant {
    folder: u64,
    /// The name O2 Cloud keeps for it.
    name: String,
    /// The server may have named it `name (n)` (the name was taken:
    /// `--on-conflict duplicate`, or a replacement beside the old copy).
    renamed_too: bool,
    size: u64,
    /// The modification date sent with it (Unix ms, whole seconds).
    sent_ms: u64,
    /// Files that are never it (old copies being replaced, this run's).
    not_these: HashSet<u64>,
}

/// Whether `candidate` is what the server names a second upload of
/// `name`: `a (2).txt` for `a.txt`.
fn is_numbered_copy(candidate: &str, name: &str) -> bool {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    };
    let rest = match ext {
        Some(ext) => candidate
            .strip_suffix(ext)
            .and_then(|c| c.strip_suffix('.')),
        None => Some(candidate),
    };
    rest.and_then(|r| r.strip_prefix(stem))
        .and_then(|r| r.strip_prefix(" ("))
        .and_then(|r| r.strip_suffix(')'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The upload `want` among `items` (its folder's files): uploaded since
/// `since_ms` (server time), with its name, size and the date it was sent
/// with; the oldest if several. Both dates must be there to tell.
fn landed(items: &[crate::api::MediaItem], want: &LandedWant, since_ms: u64) -> Option<u64> {
    let fits: Vec<&crate::api::MediaItem> = items
        .iter()
        .filter(|m| !want.not_these.contains(&m.id))
        .filter(|m| m.folderid == Some(want.folder) && m.size == Some(want.size))
        .filter(|m| {
            m.modificationdate
                .is_some_and(|d| d.abs_diff(want.sent_ms) <= MODIFY_WINDOW_MS)
        })
        .filter(|m| m.date.is_some_and(|d| d >= since_ms))
        .collect();
    // Its very name first; the server's `name (n)` only where it renames.
    let named = |exact: bool| {
        fits.iter()
            .filter(|m| {
                m.name.as_deref().is_some_and(|n| {
                    if exact {
                        n == want.name
                    } else {
                        want.renamed_too && is_numbered_copy(n, &want.name)
                    }
                })
            })
            .map(|m| m.id)
            .min()
    };
    named(true).or_else(|| named(false))
}

/// The IDs uploads of this run stored (or found after no answer): never
/// taken for another unanswered upload.
static RAN_STORED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

fn ran_stored(id: u64) {
    RAN_STORED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(id);
}

fn ran_stored_ids() -> Vec<u64> {
    RAN_STORED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// How long to wait for an unanswered upload of `size` bytes to show up:
/// 2 min, and 4 more per GB (O2 Cloud listed a 4 GB part over 10 min
/// after a `504`), up to 20 min. `O2CLOUD_LANDED_WAIT` (seconds) sets it.
fn landed_patience(size: u64) -> std::time::Duration {
    match std::env::var("O2CLOUD_LANDED_WAIT")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        Some(secs) => std::time::Duration::from_secs(secs),
        None => patience_for(size),
    }
}

fn patience_for(size: u64) -> std::time::Duration {
    let gb = size as f64 / 1e9;
    std::time::Duration::from_secs((120.0 + 240.0 * gb).min(1200.0) as u64)
}

/// Unanswered uploads waited for in vain this run: after two, an outage is
/// more likely than a slow answer, and the rest aren't waited for.
static LANDED_MISSES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const LANDED_MAX_MISSES: usize = 2;

/// Call `probe` until it finds the upload or `patience` is over: after
/// 10 s, then 20, 40 and every 60 s. A lost session stops it (and is
/// returned); other errors are tried again.
async fn poll_landed<F, Fut>(
    patience: std::time::Duration,
    mut probe: F,
) -> Result<Option<u64>, O2Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Option<u64>, O2Error>>,
{
    let start = tokio::time::Instant::now();
    let mut every = std::time::Duration::from_secs(10);
    loop {
        let left = crate::testing::wait(patience).saturating_sub(start.elapsed());
        if left.is_zero() {
            return Ok(None);
        }
        tokio::time::sleep(crate::testing::wait(every.min(left))).await;
        match probe().await {
            Ok(Some(id)) => return Ok(Some(id)),
            Ok(None) => {}
            Err(e @ (O2Error::SessionExpired | O2Error::NotLoggedIn)) => return Err(e),
            Err(_) => {}
        }
        every = (every * 2).min(std::time::Duration::from_secs(60));
    }
}

/// Wait for an upload that wasn't answered (`why`) to show up in its
/// folder, as O2 Cloud may store it all the same. Its ID if it does.
async fn await_landed(
    client: &O2Client,
    auth: &AuthConfig,
    want: &LandedWant,
    started: tokio::time::Instant,
    why: &O2Error,
) -> Result<Option<u64>, O2Error> {
    use std::sync::atomic::Ordering;
    // A slot of the cap taken now (given back if found), so waits running
    // side by side (`-j`) can't all go past it.
    let misses = LANDED_MISSES.fetch_add(1, Ordering::Relaxed);
    if misses >= LANDED_MAX_MISSES {
        crate::log::info(
            "upload",
            "unanswered; not waiting (several in vain)",
            serde_json::json!({ "name": want.name }),
        );
        return Ok(None);
    }
    // Uploaded since this piece started, in the server's time (one
    // request, only here): the local clock may be off.
    let server_since = || async {
        let now = client.change_cursor(auth).await?;
        Ok::<u64, O2Error>(now.saturating_sub(started.elapsed().as_millis() as u64 + 5_000))
    };
    let first = match server_since().await {
        Ok(ms) => Some(ms),
        Err(e @ (O2Error::SessionExpired | O2Error::NotLoggedIn)) => {
            LANDED_MISSES.fetch_sub(1, Ordering::Relaxed);
            return Err(e);
        }
        // Asked again with each look.
        Err(_) => None,
    };
    let since = std::sync::Mutex::new(first);
    let patience = landed_patience(want.size);
    crate::info!(
        "  … O2 Cloud didn't answer for {} ({}), but it may have stored it: \
         waiting for it to show up (up to {} min)",
        want.name,
        crate::redact::text(&why.to_string()),
        patience.as_secs().div_ceil(60)
    );
    crate::events::emit(
        "waiting",
        serde_json::json!({
            "name": want.name, "reason": "unanswered", "patience_s": patience.as_secs(),
        }),
    );
    let found = poll_landed(patience, || async {
        let known = *since.lock().unwrap_or_else(|e| e.into_inner());
        let since_ms = match known {
            Some(ms) => ms,
            None => {
                let ms = server_since().await?;
                *since.lock().unwrap_or_else(|e| e.into_inner()) = Some(ms);
                ms
            }
        };
        let items = client.get_folder_media(want.folder, auth).await?;
        Ok(landed(&items, want, since_ms))
    })
    .await;
    let found = match found {
        Ok(found) => found,
        Err(e) => {
            LANDED_MISSES.fetch_sub(1, Ordering::Relaxed);
            return Err(e);
        }
    };
    match found {
        Some(id) => {
            LANDED_MISSES.fetch_sub(1, Ordering::Relaxed);
            crate::info!("  ✓ {} showed up (id: {})", want.name, id);
            crate::log::info(
                "upload",
                "unanswered upload found",
                serde_json::json!({ "name": want.name, "id": id }),
            );
        }
        None => {
            crate::warn!(
                "  ⚠ {} didn't show up in {} min. O2 Cloud may still be storing it: wait a \
                 while before running the command again, or it may be sent twice (the extra \
                 copy of a part goes to the trash on a later run)",
                want.name,
                patience.as_secs().div_ceil(60)
            );
        }
    }
    Ok(found)
}

/// What became of one file in `upload-dir`.
enum FileOutcome {
    Uploaded(Uploaded),
    /// Uploaded to replace the cloud files listed (now in the trash).
    Updated(Uploaded, Vec<u64>),
    /// Older locally than in the cloud (these files): left alone.
    Older(Vec<u64>),
    /// Another size than the cloud's copy (its ID, or its parts' IDs if
    /// `true`), without `--update`: left alone.
    Differs(Vec<u64>, bool),
    /// `--dry-run`: what would be done.
    Planned(&'static str),
    /// Another size than the cloud's copy (its ID, or its parts' IDs if
    /// `true`; its size and modification date), with `--on-conflict fail`:
    /// not uploaded, and reported.
    Conflict(Vec<u64>, bool, u64, Option<u64>),
}

/// How long a replacement waits for O2 Cloud to finish checking a file
/// it was given moments ago (`MED-1017`): seen live to take over 30 s.
const VALIDATION_PATIENCE: std::time::Duration = std::time::Duration::from_secs(120);

/// `call` (a rename or delete in a replacement), waiting while O2 Cloud
/// still validates the file (`MED-1017`), up to `VALIDATION_PATIENCE`:
/// the cloud copy being replaced may be an upload of seconds ago.
async fn when_validated<T, F, Fut>(name: &str, call: F) -> Result<T, O2Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, O2Error>>,
{
    waiting_for_validation(
        name,
        VALIDATION_PATIENCE,
        std::time::Duration::from_secs(3),
        call,
    )
    .await
}

/// `when_validated`, with how long to wait in all and between tries.
async fn waiting_for_validation<T, F, Fut>(
    name: &str,
    patience: std::time::Duration,
    every: std::time::Duration,
    mut call: F,
) -> Result<T, O2Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, O2Error>>,
{
    let start = std::time::Instant::now();
    let mut said = false;
    loop {
        match call().await {
            Err(e)
                if crate::api::is_validating(&e)
                    && start.elapsed() < crate::testing::wait(patience) =>
            {
                if !said {
                    crate::info!(
                        "  … O2 Cloud is still checking the copy of {} uploaded moments ago; \
                         waiting for it (up to {} s)",
                        name,
                        patience.as_secs()
                    );
                    said = true;
                }
                crate::events::emit(
                    "waiting",
                    serde_json::json!({ "name": name, "reason": "validating", "code": "MED-1017" }),
                );
                tokio::time::sleep(crate::testing::wait(every)).await;
            }
            result => return result,
        }
    }
}

/// Upload a changed file and replace the cloud's copy `old` with it.
///
/// The server renames an upload whose name is taken (`a (1).jpg`), and a
/// file just uploaded can't be renamed until the server has validated it
/// (MED-1017, several seconds). So the old copy steps aside instead: it's
/// renamed to a temporary name (it's long validated, so that's instant),
/// the new version goes up under the real name, and only then the old one
/// goes to the trash. If anything fails, the old copy gets its name back
/// and whatever went up is taken back: the old version is never lost.
/// Where the old copy can't step aside (a temporary name would be too long),
/// the new one goes up beside it and is renamed once validated.
#[allow(clippy::too_many_arguments)]
async fn replace_file(
    client: &O2Client,
    auth: &AuthConfig,
    path: &Path,
    name: &str,
    size: u64,
    modified: Option<std::time::SystemTime>,
    folder_id: u64,
    opts: &UploadOptions,
    old: &[u64],
) -> Result<Uploaded, O2Error> {
    // The old copies' names (the file, or its parts), to put them back.
    let olds: Vec<(u64, String)> = client
        .get_media_by_ids(old, auth)
        .await?
        .into_iter()
        .filter_map(|m| m.name.map(|n| (m.id, n)))
        .collect();
    let aside: Option<Vec<(u64, String, String)>> = if olds.len() == old.len() {
        olds.iter()
            .map(|(id, n)| aside_name(n, *id).map(|tmp| (*id, n.clone(), tmp)))
            .collect()
    } else {
        None
    };
    match aside {
        Some(aside) => {
            replace_stepping_aside(
                client, auth, path, name, size, modified, folder_id, opts, &aside,
            )
            .await
        }
        None => {
            replace_then_rename(
                client, auth, path, name, size, modified, folder_id, opts, old,
            )
            .await
        }
    }
}

/// A temporary name for `name` (media `id`) while it steps aside: the same
/// extension (the server keeps a file's extension), marked with its ID.
/// `None` if it would be too long.
fn aside_name(name: &str, id: u64) -> Option<String> {
    let tmp = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{}.o2-replacing-{}.{}", stem, id, ext),
        _ => format!("{}~o2-replacing-{}", name, id),
    };
    crate::api::file_name_problem(&tmp).is_none().then_some(tmp)
}

/// `replace_file` by renaming the old copies (`aside`: ID, name, temporary
/// name) out of the way first.
#[allow(clippy::too_many_arguments)]
async fn replace_stepping_aside(
    client: &O2Client,
    auth: &AuthConfig,
    path: &Path,
    name: &str,
    size: u64,
    modified: Option<std::time::SystemTime>,
    folder_id: u64,
    opts: &UploadOptions,
    aside: &[(u64, String, String)],
) -> Result<Uploaded, O2Error> {
    // Put back the names of the first `n` copies stepped aside.
    let restore = |n: usize| async move {
        for (id, original, tmp) in &aside[..n] {
            let changes = serde_json::json!({ "name": original });
            let _ = when_validated(original, || {
                client.update_file(*id, tmp, changes.clone(), auth)
            })
            .await;
        }
    };
    for (k, (id, original, tmp)) in aside.iter().enumerate() {
        let changes = serde_json::json!({ "name": tmp });
        if let Err(e) = when_validated(original, || {
            client.update_file(*id, original, changes.clone(), auth)
        })
        .await
        {
            if !matches!(e, O2Error::SessionExpired) {
                restore(k).await;
            }
            return Err(e);
        }
    }
    crate::log::debug(
        "replace",
        "old copy stepped aside",
        serde_json::json!({ "name": name, "parts": aside.len() }),
    );

    let fresh = UploadOptions {
        skip_existing: false,
        not_these: aside.iter().map(|(id, _, _)| *id).collect(),
        ..opts.clone()
    };
    let mut done = Vec::new();
    let up = match upload_local_file(
        client,
        auth,
        path,
        name,
        size,
        modified,
        folder_id,
        &ExistingFiles::new(),
        &fresh,
        &mut done,
        None,
    )
    .await
    {
        Ok(up) => up,
        Err(e) => {
            if !matches!(e, O2Error::SessionExpired) {
                if !done.is_empty() {
                    let _ = when_validated(name, || client.delete_files(&done, auth)).await;
                }
                restore(aside.len()).await;
            }
            return Err(e);
        }
    };

    // The name taken while the old copy stood aside should be free, but
    // check: if the server named it otherwise, rename it once validated.
    let expected: Vec<String> = if up.parts > 0 {
        (1..=up.ids.len()).map(|k| part_name(name, k)).collect()
    } else {
        vec![name.to_string()]
    };
    let named: HashMap<u64, String> = client
        .get_media_by_ids(&up.ids, auth)
        .await
        .map(|items| {
            items
                .into_iter()
                .filter_map(|m| m.name.map(|n| (m.id, n)))
                .collect()
        })
        .unwrap_or_default();
    for (id, want) in up.ids.iter().zip(&expected) {
        if named.get(id).is_some_and(|n| n != want) {
            rename_new(client, auth, *id, want, name, &up).await?;
        }
    }

    let old_ids: Vec<u64> = aside.iter().map(|(id, _, _)| *id).collect();
    if let Err(e) = when_validated(name, || client.delete_files(&old_ids, auth)).await {
        if matches!(e, O2Error::SessionExpired) {
            return Err(e);
        }
        // Take the new version back and give the old one its name again,
        // so nothing is left half done.
        let undone = when_validated(name, || client.delete_files(&up.ids, auth))
            .await
            .is_ok();
        if undone {
            restore(aside.len()).await;
        }
        let ids: Vec<String> = up.ids.iter().map(u64::to_string).collect();
        return Err(e.map_message(|e| {
            format!(
                "the old version of {} couldn't be moved to the trash ({}); {}",
                name,
                e,
                if undone {
                    "the new one was taken back, so nothing changed".to_string()
                } else {
                    format!(
                        "the new one is up too (ids: {}), and the old one is named {}",
                        ids.join(", "),
                        aside[0].2
                    )
                }
            )
        }));
    }
    Ok(up)
}

/// Rename a new upload to `want`, retrying once (the server validates a
/// new file for a few seconds first; `update_file` waits for that).
async fn rename_new(
    client: &O2Client,
    auth: &AuthConfig,
    id: u64,
    want: &str,
    name: &str,
    up: &Uploaded,
) -> Result<(), O2Error> {
    let changes = serde_json::json!({ "name": want });
    let mut result =
        when_validated(name, || client.update_file(id, want, changes.clone(), auth)).await;
    if matches!(result, Err(ref e) if !matches!(e, O2Error::SessionExpired)) {
        result = client.update_file(id, want, changes, auth).await;
    }
    match result {
        Ok(()) => Ok(()),
        Err(O2Error::SessionExpired) => Err(O2Error::SessionExpired),
        Err(e) => {
            let ids: Vec<String> = up.ids.iter().map(u64::to_string).collect();
            Err(e.map_message(|e| {
                format!(
                    "the new version of {} is up (ids: {}) and the old one is in the trash, \
                 but it couldn't be renamed to {}: {}",
                    name,
                    ids.join(", "),
                    want,
                    e
                )
            }))
        }
    }
}

/// `replace_file` by uploading the new version beside the old one (the
/// server names it `name (1)`), trashing the old one, and renaming the new
/// one once the server has validated it.
#[allow(clippy::too_many_arguments)]
async fn replace_then_rename(
    client: &O2Client,
    auth: &AuthConfig,
    path: &Path,
    name: &str,
    size: u64,
    modified: Option<std::time::SystemTime>,
    folder_id: u64,
    opts: &UploadOptions,
    old: &[u64],
) -> Result<Uploaded, O2Error> {
    let fresh = UploadOptions {
        skip_existing: false,
        not_these: old.to_vec(),
        ..opts.clone()
    };
    // What has gone up so far, to take it back if the upload fails
    // halfway (parts of a split file): the old version stays as it was.
    let mut done = Vec::new();
    let up = match upload_local_file(
        client,
        auth,
        path,
        name,
        size,
        modified,
        folder_id,
        &ExistingFiles::new(),
        &fresh,
        &mut done,
        None,
    )
    .await
    {
        Ok(up) => up,
        Err(e) => {
            if !done.is_empty() && !matches!(e, O2Error::SessionExpired) {
                let _ = when_validated(name, || client.delete_files(&done, auth)).await;
            }
            return Err(e);
        }
    };
    let ids: Vec<String> = up.ids.iter().map(u64::to_string).collect();
    match when_validated(name, || client.delete_files(old, auth)).await {
        Ok(()) => {}
        Err(O2Error::SessionExpired) => return Err(O2Error::SessionExpired),
        // Take the new version back, so nothing is left half done.
        Err(e) => {
            let undone = when_validated(name, || client.delete_files(&up.ids, auth))
                .await
                .is_ok();
            return Err(e.map_message(|e| {
                format!(
                    "the old version of {} couldn't be moved to the trash ({}); {}",
                    name,
                    e,
                    if undone {
                        "the new one was taken back, so nothing changed".to_string()
                    } else {
                        format!("the new one is up too (ids: {})", ids.join(", "))
                    }
                )
            }));
        }
    }
    for (k, id) in up.ids.iter().enumerate() {
        let new_name = if up.parts > 0 {
            part_name(name, k + 1)
        } else {
            name.to_string()
        };
        rename_new(client, auth, *id, &new_name, name, &up).await?;
    }
    Ok(up)
}

/// The folder `name` inside `parent`, if it exists.
fn find_folder(folders: &[crate::api::FolderEntry], name: &str, parent: u64) -> Option<u64> {
    find_folder_entry(folders, name, parent, false).map(|f| f.id)
}

/// The folder `name` inside `parent`, if it exists: the one of that very
/// name, else one whose name differs only in how its accents are encoded
/// (see `match_key`, #84), the composed one first, then the oldest. With
/// `exact` (a local sibling's name differs from it only so), only the
/// first.
fn find_folder_entry<'a>(
    folders: &'a [crate::api::FolderEntry],
    name: &str,
    parent: u64,
    exact: bool,
) -> Option<&'a crate::api::FolderEntry> {
    let stored = o2_name(name);
    let in_parent = || {
        folders
            .iter()
            .filter(|f| f.parentid == parent && f.id != f.parentid)
    };
    if let Some(f) = in_parent().find(|f| f.name == stored) {
        return Some(f);
    }
    if exact {
        return None;
    }
    let key = crate::util::match_key(name);
    in_parent()
        .filter(|f| crate::util::match_key(&f.name) == key)
        .min_by_key(|f| (crate::util::composed(&f.name) != f.name.as_str(), f.id))
}

/// The local entries (files and directories apart) whose name differs
/// from a sibling's only in how its accents are encoded: two names on
/// disk (Linux, Windows) that the cloud would take as one. They are
/// matched and uploaded by their very name, as they are.
fn accent_twins(entries: &[(PathBuf, bool)]) -> HashSet<PathBuf> {
    let mut groups: HashMap<(&Path, bool, String), Vec<&PathBuf>> = HashMap::new();
    for (path, is_dir) in entries {
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
            let name = name.to_string_lossy();
            groups
                .entry((parent, *is_dir, crate::util::match_key(&name)))
                .or_default()
                .push(path);
        }
    }
    groups
        .into_values()
        .filter(|paths| {
            let names: HashSet<String> = paths
                .iter()
                .filter_map(|p| p.file_name())
                .map(|n| o2_name(&n.to_string_lossy()).into_owned())
                .collect();
            names.len() > 1
        })
        .flatten()
        .cloned()
        .collect()
}

/// How many folders an upload of `entries` (the local directory's, itself
/// first) would create: those the cloud doesn't have yet under their
/// parent, everything below a new folder included.
fn folders_to_create(
    local_dir: &Path,
    entries: &[(PathBuf, bool)],
    top_name: Option<&str>,
    folders: &[crate::api::FolderEntry],
    root_parent: u64,
    twins: &HashSet<PathBuf>,
) -> usize {
    /// A folder: one the cloud has, or the n-th to be created.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum Node {
        Known(u64),
        New(usize),
    }
    // New folders by parent and the name O2 Cloud keeps (two local names
    // it keeps as one, `trip 📷` and `trip 🎉`, are one folder there).
    let mut created: HashMap<(Node, String), usize> = HashMap::new();
    let mut place = |parent: Node, name: &str, exact: bool| -> Node {
        if let Node::Known(p) = parent {
            if let Some(f) = find_folder_entry(folders, name, p, exact) {
                return Node::Known(f.id);
            }
        }
        let next = created.len();
        let stored = o2_name(name);
        let made = if exact {
            stored.into_owned()
        } else {
            crate::util::composed(&stored).into_owned()
        };
        Node::New(*created.entry((parent, made)).or_insert(next))
    };
    let top = match top_name {
        Some(name) => place(Node::Known(root_parent), name, false),
        None => Node::Known(root_parent),
    };
    let mut map: HashMap<&Path, Node> = HashMap::new();
    map.insert(local_dir, top);
    let mut dirs: Vec<&PathBuf> = entries
        .iter()
        .filter(|(p, is_dir)| *is_dir && p != local_dir)
        .map(|(p, _)| p)
        .collect();
    dirs.sort_by_key(|p| p.as_os_str().len());
    for dir in dirs {
        let parent = dir
            .parent()
            .and_then(|p| map.get(p).copied())
            .unwrap_or(top);
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let node = place(parent, &name, twins.contains(dir));
        map.insert(dir, node);
    }
    created.len()
}

/// Why an upload needing `new` folders won't fit in an account with
/// `live` folders and at least `trashed` in the trash, if it won't.
fn folder_limit_problem(live: usize, trashed: usize, new: usize) -> Option<String> {
    let max = crate::api::MAX_FOLDERS;
    if live + trashed + new <= max {
        return None;
    }
    let trash = if trashed > 0 {
        format!(
            " and {} in the trash (they count until deleted for good: `o2cloud trash empty`)",
            trashed
        )
    } else {
        String::new()
    };
    Some(format!(
        "this needs {} new folder(s), but the account has {} folder(s){} and O2 Cloud allows \
         {} in all (FOL-1035): it would stop when it reached them. Upload fewer folders at a \
         time, or make room",
        new, live, trash, max
    ))
}

/// `err` with the reason, if O2 Cloud rejected the JPEG at `path`
/// (`MED-1000`) because of a colour profile it can't read.
fn explain_rejection(err: O2Error, path: &Path) -> O2Error {
    let code = err.sapi_code().map(str::to_string);
    let O2Error::Api(api) = &err else {
        return err;
    };
    // What the server said, without what was added to it.
    let said = api
        .message
        .split(" — ")
        .next()
        .unwrap_or(&api.message)
        .to_string();
    // An image that isn't what its extension says.
    if matches!(code.as_deref(), Some("MED-1050" | "MED-1000")) {
        if let Ok(Some(m)) = crate::filetype::mismatch(path) {
            return err.with_message(format!(
                "{} — it's {} named .{}: `o2cloud fix <file> --apply` renames it to .{}",
                said,
                m.is.described(),
                path.extension()
                    .map(|e| e.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                m.is.extension()
            ));
        }
    }
    let is_jpeg = path.extension().is_some_and(|e| {
        let e = e.to_string_lossy().to_lowercase();
        e == "jpg" || e == "jpeg"
    });
    if is_jpeg && code.as_deref() == Some("MED-1000") {
        if let Some(problem) = crate::jpeg::read_header(path)
            .ok()
            .and_then(|b| crate::jpeg::profile_problem(&b))
        {
            return err.with_message(format!("{} — {}", said, crate::jpeg::describe(&problem)));
        }
    }
    err
}

/// What `fix` found about names O2 Cloud changes (see `fix_names`).
#[derive(Default)]
struct NameFixes {
    results: Vec<serde_json::Value>,
    /// Names O2 Cloud changes.
    found: usize,
    renamed: usize,
    failed: usize,
    /// Files whose name is about to change: left to the next run for the
    /// extension and colour checks (their extension is the name's end,
    /// `jpg"`, until then).
    files: HashSet<PathBuf>,
}

/// The files and folders in `entries` (under the `given` paths) whose
/// names O2 Cloud changes (`o2_renamed`: the quotes around them, a final
/// dot), which it then never finds again: `upload-dir` sends them each
/// run, as `name (1)` copies (#70). With `apply`, renamed to the name it
/// keeps as is (`o2_steady_name`), and to the right extension too if
/// they're something else (`"a.jpg"` that is a PNG: `a.png`), in one go.
/// Refused: a name that is taken, that two would get, that would be
/// empty or hidden. Files in parts are left: their parts' names are
/// kept as they are. The paths given aren't renamed, only said.
fn fix_names(entries: &[(PathBuf, bool)], given: &[PathBuf], apply: bool) -> NameFixes {
    let mut out = NameFixes::default();
    // (path, is_dir, new name, what it is if not what it says).
    let mut todo: Vec<(PathBuf, bool, String, Option<crate::filetype::Mismatch>)> = Vec::new();
    for (path, is_dir) in entries {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let Some(steady) = crate::util::o2_steady_name(&name, *is_dir) else {
            continue;
        };
        let stored = crate::util::o2_renamed(&name, *is_dir).unwrap_or_default();
        if !is_dir && std::fs::metadata(path).is_ok_and(|m| m.len() > DEFAULT_PART_SIZE) {
            crate::detail!(
                "  = {}: left as it is; it goes up in parts, whose names O2 Cloud keeps",
                path.display()
            );
            continue;
        }
        out.found += 1;
        if given.contains(path) {
            crate::warn!(
                "  ⚠ {}: O2 Cloud keeps it as {}, so it can't find it again; rename it yourself \
                 to {} (what you give fix isn't renamed)",
                path.display(),
                stored,
                steady
            );
            let mut entry = serde_json::json!({
                "path": path.display().to_string(), "problem": "name", "stored_as": stored,
                "rename_to": path.with_file_name(&steady).display().to_string(), "fixed": false,
            });
            if apply {
                out.failed += 1;
                entry["error"] = "a path given to fix isn't renamed".into();
            }
            out.results.push(entry);
            continue;
        }
        let mut new_name = steady;
        let mut is = None;
        if !is_dir {
            out.files.insert(path.clone());
            if !new_name.is_empty() {
                let named = path.with_file_name(&new_name);
                if let Ok(Some(m)) = crate::filetype::mismatch_named(path, &named) {
                    if let Some(n) = m.rename_to.file_name() {
                        new_name = n.to_string_lossy().into_owned();
                    }
                    is = Some(m);
                }
            }
        }
        todo.push((path.clone(), *is_dir, new_name, is));
    }
    // Two given one name: neither.
    let mut taken: HashMap<PathBuf, usize> = HashMap::new();
    for (path, _, new_name, _) in &todo {
        *taken.entry(path.with_file_name(new_name)).or_default() += 1;
    }
    // Files first, then folders from the deepest: a folder renamed first
    // would leave the paths below it out of date.
    todo.sort_by_key(|(p, is_dir, _, _)| (*is_dir, std::cmp::Reverse(p.components().count())));
    for (path, is_dir, new_name, is) in todo {
        let target = path.with_file_name(&new_name);
        let stored = path
            .file_name()
            .and_then(|n| crate::util::o2_renamed(&n.to_string_lossy(), is_dir))
            .unwrap_or_default();
        let slash = if is_dir { "/" } else { "" };
        let mut entry = serde_json::json!({
            "path": path.display().to_string(),
            "problem": "name",
            "stored_as": stored,
            "rename_to": if new_name.is_empty() {
                serde_json::Value::Null
            } else {
                target.display().to_string().into()
            },
        });
        if let Some(m) = &is {
            entry["named_as"] = m.named_as.name().into();
            entry["is"] = m.is.name().into();
        }
        let stem = new_name.rsplit_once('.').map_or(&*new_name, |(s, _)| s);
        let refused = if new_name.trim().is_empty() {
            Some("nothing would be left of its name".to_string())
        } else if is_skipped_name(&new_name) {
            Some(format!(
                "{} is a hidden or system name, which upload-dir leaves out",
                new_name
            ))
        } else if !is_dir && stem.trim().is_empty() {
            Some("nothing would be left of its name before the extension".to_string())
        } else if taken[&target] > 1 {
            Some(format!("another one would be {} too", new_name))
        } else if target.symlink_metadata().is_ok() {
            // On a disk that ignores case, `a.jpg` also finds `A.JPG`.
            Some(format!("{} is already there", new_name))
        } else {
            None
        };
        let also = is
            .as_ref()
            .map(|m| {
                format!(
                    " (and it's {}, not {})",
                    m.is.described(),
                    m.named_as.name()
                )
            })
            .unwrap_or_default();
        if new_name.is_empty() {
            if apply {
                out.failed += 1;
                entry["error"] = "nothing would be left of its name".into();
            }
            crate::warn!(
                "  ⚠ {}{}: O2 Cloud takes the quotes around a name off, and nothing is left of \
                 this one, so it can't upload it; rename it yourself",
                path.display(),
                slash
            );
            entry["fixed"] = false.into();
        } else if let Some(why) = refused {
            if apply {
                out.failed += 1;
                entry["error"] = why.clone().into();
            }
            crate::warn!(
                "  ⚠ {}{}: O2 Cloud keeps it as {}{}, so it can't find it again; it can't be \
                 renamed to {}{}: {}; rename it yourself",
                path.display(),
                slash,
                stored,
                slash,
                new_name,
                slash,
                why
            );
            entry["fixed"] = false.into();
        } else if !apply {
            crate::info!(
                "  • {}{}: O2 Cloud keeps it as {}{}, so it can't find it again and sends it \
                 each time{}; --apply renames it to {}{}",
                path.display(),
                slash,
                stored,
                slash,
                also,
                new_name,
                slash
            );
            entry["fixed"] = false.into();
        } else {
            match std::fs::rename(&path, &target) {
                Ok(()) => {
                    out.renamed += 1;
                    crate::info!(
                        "  ✓ {}{} → {}{}{}",
                        path.display(),
                        slash,
                        new_name,
                        slash,
                        also
                    );
                    entry["fixed"] = true.into();
                }
                Err(e) => {
                    out.failed += 1;
                    crate::warn!("  ⚠ {}: couldn't rename it: {}", path.display(), e);
                    entry["fixed"] = false.into();
                    entry["error"] = e.to_string().into();
                }
            }
        }
        out.results.push(entry);
    }
    out
}

/// Check the images in `paths` (files, or folders searched recursively):
/// those whose extension doesn't match what they are (a WebP or HEIC photo
/// named `.jpg`, a MOV video named `.mp4`, see `crate::filetype`), and
/// JPEGs with a colour profile
/// O2 Cloud can't read (see `crate::jpeg`). With `apply`, the first are
/// renamed to the right extension (unless that name is taken) and the
/// second repaired: written next to the original and renamed over it,
/// keeping its modification date.
pub fn fix_jpeg(paths: &[PathBuf], apply: bool, json: bool) -> Result<(), O2Error> {
    let collect = || -> Result<Vec<(PathBuf, bool)>, O2Error> {
        let mut all = Vec::new();
        for path in paths {
            if path.is_dir() {
                let mut skipped = 0;
                walk_dir(path, &mut all, &mut skipped)?;
            } else if path.exists() {
                all.push((path.clone(), false));
            } else {
                return Err(O2Error::NotFound(format!("{}", path.display())));
            }
        }
        // `fix a a/b`: each once (twice, a name would look taken by itself).
        let mut seen = HashSet::new();
        all.retain(|(p, _)| seen.insert(p.clone()));
        Ok(all)
    };
    let mut entries = collect()?;
    // First the names O2 Cloud changes; renamed, what they now are.
    let names = fix_names(&entries, paths, apply);
    if names.renamed > 0 {
        entries = collect()?;
    }
    let mut files: Vec<PathBuf> = entries
        .into_iter()
        .filter(|(p, d)| !d && (apply || !names.files.contains(p)))
        .map(|(p, _)| p)
        .collect();
    files.retain(|p| {
        p.extension()
            .is_some_and(|e| crate::filetype::Kind::of_extension(&e.to_string_lossy()).is_some())
    });

    let (mut mislabelled, mut fixed, mut damaged, mut failed) = (0, 0, 0, names.failed);
    let (mut wrong_extension, mut renamed) = (0, 0);
    let mut results = names.results;
    for original in &files {
        // First its extension: what it says it is against what it is.
        let mut path = original.clone();
        match crate::filetype::mismatch(original) {
            Err(e) => {
                crate::warn!("  ⚠ Can't read {}: {}", original.display(), e);
                failed += 1;
                continue;
            }
            Ok(None) => {}
            Ok(Some(m)) => {
                wrong_extension += 1;
                let mut entry = serde_json::json!({
                    "path": original.display().to_string(),
                    "problem": "extension",
                    "named_as": m.named_as.name(),
                    "is": m.is.name(),
                    "rename_to": m.rename_to.display().to_string(),
                });
                let target = m
                    .rename_to
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned());
                let target = target.unwrap_or_default();
                if !apply {
                    crate::info!(
                        "  • {}: it's {}, not {} (its name should end in .{})",
                        original.display(),
                        m.is.described(),
                        m.named_as.name(),
                        m.is.extension()
                    );
                    entry["fixed"] = false.into();
                } else if m.rename_to.exists() {
                    // On a disk that ignores case, `a.webp` also finds `A.WEBP`.
                    failed += 1;
                    crate::warn!(
                        "  ⚠ {}: it's {}, but {} is already there; rename it yourself",
                        original.display(),
                        m.is.described(),
                        target
                    );
                    entry["fixed"] = false.into();
                    entry["error"] = format!("{} exists", target).into();
                } else {
                    match std::fs::rename(original, &m.rename_to) {
                        Ok(()) => {
                            renamed += 1;
                            crate::info!(
                                "  ✓ {} → {} (it's {})",
                                original.display(),
                                target,
                                m.is.described()
                            );
                            if !m.is.shown_by_o2() {
                                crate::info!(
                                    "    (O2 Cloud keeps .{} files as plain files, without a \
                                     preview or player)",
                                    m.is.extension()
                                );
                            }
                            entry["fixed"] = true.into();
                            path = m.rename_to.clone();
                        }
                        Err(e) => {
                            failed += 1;
                            crate::warn!("  ⚠ {}: couldn't rename it: {}", original.display(), e);
                            entry["fixed"] = false.into();
                            entry["error"] = e.to_string().into();
                        }
                    }
                }
                results.push(entry);
            }
        }
        // Then, for a JPEG (by its name, as it now is), its colour profile.
        let is_jpeg = path.extension().is_some_and(|e| {
            crate::filetype::Kind::of_extension(&e.to_string_lossy())
                == Some(crate::filetype::Kind::Jpeg)
        });
        if !is_jpeg {
            continue;
        }
        let path = &path;
        let Ok(bytes) = crate::jpeg::read_header(path) else {
            crate::warn!("  ⚠ Can't read {}", path.display());
            failed += 1;
            continue;
        };
        let Some(problem) = crate::jpeg::profile_problem(&bytes) else {
            continue;
        };
        let mut entry = serde_json::json!({ "path": path.display().to_string() });
        match problem {
            crate::jpeg::ProfileProblem::Mislabelled { chunks } => {
                mislabelled += 1;
                entry["problem"] = "mislabelled".into();
                entry["chunks"] = chunks.into();
                if apply {
                    // Only the header was read: the whole file now.
                    let whole = std::fs::read(path).map_err(O2Error::Io);
                    match whole.and_then(|whole| rewrite_keeping_date(path, &whole)) {
                        Ok(()) => {
                            fixed += 1;
                            crate::info!(
                                "  ✓ {}: colour profile relabelled ({} chunks)",
                                path.display(),
                                chunks
                            );
                        }
                        Err(e) => {
                            failed += 1;
                            crate::warn!("  ⚠ {}: couldn't repair it: {}", path.display(), e);
                            entry["error"] = e.to_string().into();
                        }
                    }
                } else {
                    crate::info!(
                        "  • {}: colour profile split into {} chunks all labelled \"1 of 1\"",
                        path.display(),
                        chunks
                    );
                }
                entry["fixed"] = (apply && entry.get("error").is_none()).into();
            }
            crate::jpeg::ProfileProblem::Broken { chunks } => {
                damaged += 1;
                crate::warn!(
                    "  ✗ {}: colour profile damaged ({} chunks); can't be repaired safely — \
                     save it again from an image editor",
                    path.display(),
                    chunks
                );
                entry["problem"] = "damaged".into();
                entry["chunks"] = chunks.into();
                entry["fixed"] = false.into();
            }
        }
        results.push(entry);
    }

    crate::info!("Checked {} file(s).", files.len());
    if names.found > 0 && apply {
        crate::info!(
            "✓ Renamed {} of {} whose names O2 Cloud changes (the quotes around them, a final \
             dot).",
            names.renamed,
            names.found
        );
    } else if names.found > 0 {
        crate::info!(
            "→ {} whose names O2 Cloud changes (the quotes around them, a final dot): it can't \
             find them again, so upload-dir sends them each time and keeps a `name (1)` copy; \
             run again with --apply to rename them (their contents and dates don't change).",
            names.found
        );
    }
    if wrong_extension == 0 && mislabelled == 0 && damaged == 0 && names.found == 0 {
        crate::info!(
            "✓ All of them are what their extension says, and none has a colour profile \
             O2 Cloud can't read."
        );
    }
    if wrong_extension > 0 && apply {
        crate::info!(
            "✓ Renamed {} of {} whose extension didn't match what they are.",
            renamed,
            wrong_extension
        );
    } else if wrong_extension > 0 {
        crate::info!(
            "→ {} whose extension doesn't match what they are (the computer may open them \
             with the wrong program or not at all, and O2 Cloud may reject them); run again \
             with --apply to rename them (the files themselves don't change).",
            wrong_extension
        );
    }
    if mislabelled > 0 && apply {
        crate::info!(
            "✓ Repaired {} of {} with a mislabelled colour profile.",
            fixed,
            mislabelled
        );
    } else if mislabelled > 0 {
        crate::info!(
            "→ {} with a mislabelled colour profile; run again with --apply to repair them \
             (only the labels change, not the image).",
            mislabelled
        );
    }
    if damaged > 0 {
        crate::warn!(
            "⚠ {} with a damaged colour profile; save them again from an image editor.",
            damaged
        );
    }
    if json {
        print_json(&serde_json::Value::Array(results));
    }
    if failed > 0 {
        return Err(O2Error::Invalid(format!(
            "{} file(s) couldn't be read, renamed or repaired",
            failed
        )));
    }
    Ok(())
}

/// Replace `path` with its repaired contents: written to a temporary
/// file in the same folder, checked, given the original's modification
/// date and permissions, then renamed over it.
fn rewrite_keeping_date(path: &Path, original: &[u8]) -> Result<(), O2Error> {
    let fixed = crate::jpeg::repair(original)
        .ok_or_else(|| O2Error::Invalid("nothing to repair".into()))?;
    let meta = std::fs::metadata(path)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{}.o2fix-{}", name, std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut file, &fixed)?;
        file.sync_all()?;
        if let Ok(modified) = meta.modified() {
            file.set_modified(modified)?;
        }
        drop(file);
        std::fs::set_permissions(&tmp, meta.permissions())?;
        if std::fs::read(&tmp)? != fixed {
            return Err(std::io::Error::other("the written file doesn't match"));
        }
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(result?)
}

/// Whether uploading needs the cloud's file listing: to skip what is
/// already there, or to check for old parts before a split upload.
fn needs_listing(opts: &UploadOptions, largest_file: u64) -> bool {
    opts.skip_existing || opts.update || opts.dry_run || largest_file > opts.part_size
}

/// The folder `--folder` (or a destination argument) names: an ID as
/// given, or a path (`/Photos/2024`) looked up. `None` for none given.
pub async fn folder_arg(
    client: &O2Client,
    auth: &AuthConfig,
    arg: Option<&str>,
) -> Result<Option<u64>, O2Error> {
    let Some(arg) = arg else {
        return Ok(None);
    };
    let folders = client.get_all_folders(auth).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    // A folder's ID, or else a path or name (`2024` can be a folder's
    // name), as `ls` takes them.
    if let Ok(id) = arg.parse::<u64>() {
        if folder_name.contains_key(&id) {
            return Ok(Some(id));
        }
    }
    resolve_target(Some(arg.to_string()), &folders, &folder_name).map(Some)
}

/// The root folder's ID.
async fn root_folder_id(client: &O2Client, auth: &AuthConfig) -> Result<u64, O2Error> {
    let folders = client.get_all_folders(auth).await?;
    folders
        .iter()
        .find(|f| f.name == "/")
        .map(|f| f.id)
        .ok_or_else(|| O2Error::NotFound("Root folder not found".into()))
}

/// Upload a local file to O2 Cloud. Its `--json` entry (also a `file`
/// event with `--json-lines`) goes to `entries`, also when it ends in a
/// conflict (then with the error after it).
pub async fn upload_file(
    client: &O2Client,
    auth: &AuthConfig,
    local_path: &Path,
    folder_id: Option<u64>,
    opts: &UploadOptions,
    entries: &mut Vec<serde_json::Value>,
    listing: Option<&[crate::api::MediaItem]>,
) -> Result<(), O2Error> {
    // Read file metadata
    let metadata = tokio::fs::metadata(local_path).await.map_err(|e| {
        O2Error::Io(std::io::Error::new(
            e.kind(),
            format!("Cannot read file {}: {}", local_path.display(), e),
        ))
    })?;
    let size = metadata.len();
    let name = local_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| O2Error::Invalid("Invalid file name".into()))?
        .to_string();
    if is_empty_image(&name, size) {
        return Err(O2Error::Invalid(format!(
            "{} is empty, and O2 Cloud rejects empty .{} images",
            name,
            REJECTED_IF_EMPTY.join(", .")
        )));
    }
    // A name O2 Cloud changes: never found again by it (in parts, the
    // parts' names are kept as they are).
    if size <= opts.part_size {
        if let Some(stored) = crate::util::o2_renamed(&name, false) {
            crate::warn!(
                "  ⚠ {}: O2 Cloud keeps it as {}, so it won't find it again under its name and \
                 each upload makes a new copy; rename it to {} first",
                name,
                stored,
                crate::util::o2_steady_name(&name, false).unwrap_or_default()
            );
        }
    }

    let folder_id = match folder_id {
        Some(id) => id,
        None => root_folder_id(client, auth).await?,
    };
    // A name with its accents decomposed needs the listing too: the cloud
    // may have it composed, or decomposed (#84).
    let decomposed = crate::util::composed(&name) != name.as_str();
    let (existing, mdates) = if needs_listing(opts, size) || decomposed {
        // Uploads of the last minutes may not be in the folder's listing
        // yet: then the account's (from the cache), once they show up, so
        // a file sent a moment ago isn't sent again as `name (1)`.
        let media: Vec<crate::api::MediaItem> = match listing {
            // Settled once for all the files of the command.
            Some(all) => all
                .iter()
                .filter(|m| m.folderid == Some(folder_id))
                .cloned()
                .collect(),
            None => client.get_folder_media(folder_id, auth).await?,
        };
        let mdates: HashMap<u64, u64> = media
            .iter()
            .filter_map(|m| m.modificationdate.map(|d| (m.id, d)))
            .collect();
        (existing_files(&media), mdates)
    } else {
        (ExistingFiles::new(), HashMap::new())
    };
    // The cloud's name for it, if it differs only in how its accents are
    // encoded; else its own, composed (#84). Output and events keep the
    // local one, as before.
    let local_name = name.clone();
    let name = existing.spelling(Some(folder_id), &name, false);
    let modified = metadata.modified().ok();
    let local_ms = modified.map(mtime_ms).unwrap_or(0);
    let decide_with = |opts: &UploadOptions| {
        decide(
            &name,
            size,
            local_ms,
            Some(folder_id),
            &existing,
            &mdates,
            &HashSet::new(),
            opts,
        )
    };
    let mut decision = decide_with(opts);
    // A part there more than once, not all of this file: said as such.
    if matches!(decision, Decision::Differs { .. }) && opts.on_conflict != OnConflict::Skip {
        if let Some(message) =
            repeated_parts_problem(&name, size, local_ms, folder_id, &existing, opts)
        {
            output_entry(
                entries,
                serde_json::json!({
                    "local": local_path.display().to_string(),
                    "name": local_name,
                    "folderid": folder_id,
                    "size": size,
                    "skipped": true,
                    "action": "conflict",
                    "error": message,
                }),
            );
            return Err(O2Error::Conflict(message));
        }
    }
    // The folder has it with another size: as `--on-conflict` says.
    if let Decision::Differs {
        cloud,
        parts,
        size: cloud_size,
    } = &decision
    {
        let cloud_ms = cloud.first().and_then(|id| mdates.get(id).copied());
        let policy = match opts.on_conflict {
            OnConflict::Ask => match ask_conflict(&name, size, local_ms, *cloud_size, cloud_ms) {
                Answer::Once(p) | Answer::All(p) => p,
                Answer::Quit => {
                    return Err(O2Error::Invalid(
                        "stopped at your request; nothing was uploaded".into(),
                    ))
                }
            },
            policy => policy,
        };
        let mut out = serde_json::json!({
            "local": local_path.display().to_string(),
            "name": local_name,
            "folderid": folder_id,
            "size": size,
            "skipped": true,
        });
        match policy {
            OnConflict::Overwrite => {
                decision = decide_with(&UploadOptions {
                    on_conflict: OnConflict::Overwrite,
                    ..opts.clone()
                });
            }
            OnConflict::Skip => {
                crate::info!("≠ {} is already there with another size: left alone", name);
                {
                    out["action"] = "differs".into();
                    if *parts {
                        out["parts"] = cloud.clone().into();
                    } else {
                        out["id"] = cloud.first().copied().into();
                    }
                    output_entry(entries, out);
                }
                return Ok(());
            }
            _ => {
                {
                    out["action"] = "conflict".into();
                    out["modified"] = format_date_iso(Some(local_ms));
                    let mut there = serde_json::json!({
                        "size": cloud_size,
                        "modified": format_date_iso(cloud_ms),
                    });
                    if *parts {
                        there["parts"] = cloud.clone().into();
                    } else {
                        there["id"] = cloud.first().copied().into();
                    }
                    out["cloud"] = there;
                    output_entry(entries, out);
                }
                return Err(O2Error::Conflict(format!(
                    "this folder already has {} with another size ({} there, {} here): not \
                     uploaded. Use --on-conflict overwrite to replace it, or --on-conflict \
                     duplicate to keep both (the new one as `{}`)",
                    name,
                    format_size(*cloud_size),
                    format_size(size),
                    duplicate_name(&name)
                )));
            }
        }
    }

    let bar = crate::ui::start("Uploading", 1, size);
    let key = serde_json::json!({ "name": local_name });
    let (uploaded, replaced, sha256) = crate::events::track(key, size, async {
        let mut replaced = None;
        let uploaded = if let Decision::Changed { old } = decision {
            crate::info!(
                "→ Replacing {} in the cloud with {} ({})...",
                name,
                local_path.display(),
                format_size(size)
            );
            let up = replace_file(
                client, auth, local_path, &name, size, modified, folder_id, opts, &old,
            )
            .await?;
            replaced = Some(old);
            up
        } else {
            crate::info!(
                "→ Uploading {} ({})...",
                local_path.display(),
                format_size(size)
            );
            upload_local_file(
                client,
                auth,
                local_path,
                &name,
                size,
                modified,
                folder_id,
                &existing,
                opts,
                &mut Vec::new(),
                None,
            )
            .await?
        };
        Ok::<_, O2Error>((uploaded, replaced, crate::events::sha256(size)))
    })
    .await?;

    drop(bar);
    crate::cache::note_uploaded(&auth.msisdn, &uploaded.sent);
    let all_skipped = uploaded.skipped == uploaded.ids.len();
    let done = if all_skipped {
        "Already uploaded"
    } else {
        "Uploaded successfully"
    };
    match uploaded.ids.as_slice() {
        [id] => crate::info!("✓ {} (id: {})", done, id),
        ids => {
            let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
            crate::info!(
                "✓ {} in {} parts (ids: {})",
                done,
                ids.len(),
                ids.join(", ")
            );
        }
    }
    {
        let mut out = serde_json::json!({
            "local": local_path.display().to_string(),
            "name": local_name,
            "folderid": folder_id,
            "size": size,
            "skipped": all_skipped,
            "ids": uploaded.ids,
        });
        if uploaded.parts > 0 {
            out["parts"] = uploaded.ids.clone().into();
        } else {
            out["id"] = uploaded.ids[0].into();
        }
        if !uploaded.trashed.is_empty() {
            out["duplicates_trashed"] = uploaded.trashed.clone().into();
        }
        // Said as found (`upload_local_file`).
        if !uploaded.duplicates.is_empty() {
            out["duplicates"] = uploaded.duplicates.clone().into();
        }
        if let Some(old) = replaced {
            out["action"] = "updated".into();
            out["replaced"] = old.into();
        } else {
            out["action"] = if all_skipped { "skipped" } else { "uploaded" }.into();
        }
        if let Some(sha) = sha256 {
            out["sha256"] = sha.into();
        }
        output_entry(entries, out);
    }
    Ok(())
}

/// A file's result: a `file` event with `--json-lines`, and kept for
/// `--json`.
fn output_entry(entries: &mut Vec<serde_json::Value>, entry: serde_json::Value) {
    crate::events::emit("file", entry.clone());
    entries.push(entry);
}

// ------------------------------------------------------------------
// Recursive Directory Upload
// ------------------------------------------------------------------

/// Upload a local directory recursively.  The directory is recreated as a
/// folder of the same name inside the target (reusing it if it exists),
/// with matching subfolders, then all files are uploaded, `opts.jobs` at
/// a time. With `extensions` (see `normalize_extensions`), only files
/// with one of them, and only the subfolders that hold some.
/// `mirror`: with `--delete`, the most files and folders it may move to
/// the trash, and whether `--delete-max` said so (see `mirror`).
#[allow(clippy::too_many_arguments)]
pub async fn upload_dir(
    client: &O2Client,
    auth: &AuthConfig,
    local_dir: &Path,
    parent_folder_id: Option<u64>,
    opts: &UploadOptions,
    extensions: &[String],
    json: bool,
    mirror: Option<(usize, bool)>,
) -> Result<(), O2Error> {
    use futures_util::StreamExt;

    // The folder list, asked for once: for the target and to find the
    // folders that already exist.
    let existing_folders = client.get_all_folders(auth).await?;
    let root_parent = match parent_folder_id {
        Some(id) => id,
        None => existing_folders
            .iter()
            .find(|f| f.name == "/")
            .map(|f| f.id)
            .ok_or_else(|| O2Error::NotFound("Root folder not found".into()))?,
    };

    // Collect all files and directories to upload, skipping hidden and
    // system entries (see `is_skipped_name`).
    // The walk is synchronous filesystem work, so keep it off the runtime.
    let dir = local_dir.to_path_buf();
    let wanted = extensions.to_vec();
    let (entries, skipped_entries, total_size, largest_file) = spawn_blocking_io(move || {
        let mut entries: Vec<(PathBuf, bool)> = Vec::new(); // (path, is_dir)
        let mut skipped_entries = 0u32;
        walk_dir(&dir, &mut entries, &mut skipped_entries)?;
        if !wanted.is_empty() {
            keep_extensions(&mut entries, &dir, &wanted);
        }
        let sizes: Vec<u64> = entries
            .iter()
            .filter(|(_, is_dir)| !is_dir)
            .filter_map(|(p, _)| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .collect();
        let largest_file = sizes.iter().copied().max().unwrap_or(0);
        let total_size = if wanted.is_empty() {
            dir_size(&dir)
        } else {
            sizes.iter().sum()
        };
        Ok((entries, skipped_entries, total_size, largest_file))
    })
    .await?;
    let mut cloud_files: Vec<mirror::CloudFile> = Vec::new();
    let (existing, mdates) = if needs_listing(opts, largest_file) || mirror.is_some() {
        // Uploads of the last minute may not be listed yet: wait for
        // them rather than upload them again as `name (1)`.
        let (media, unsettled) = client.get_all_media_settled(auth, SETTLE_WAIT).await?;
        if mirror.is_some() {
            // What is deleted is decided on the server's own listing, not
            // the local cache.
            let fresh = client.get_all_media_uncached(auth).await?;
            cloud_files = cloud_files_of(&fresh, &existing_folders);
        }
        if unsettled > 0 {
            crate::warn!(
                "⚠ {} file(s) uploaded moments ago still aren't listed; if any of them \
                 is in this folder it may be uploaded again as `name (1)`",
                unsettled
            );
        }
        let mdates: HashMap<u64, u64> = media
            .iter()
            .filter_map(|m| m.modificationdate.map(|d| (m.id, d)))
            .collect();
        (existing_files(&media), mdates)
    } else {
        (ExistingFiles::new(), HashMap::new())
    };

    // Count files for progress
    let file_count = entries.iter().filter(|(_, is_dir)| !is_dir).count();
    let only = extensions
        .iter()
        .map(|e| format!(".{}", e))
        .collect::<Vec<_>>()
        .join(", ");
    if !extensions.is_empty() && file_count == 0 {
        return Err(O2Error::NotFound(format!(
            "no {} files in {}",
            only,
            local_dir.display()
        )));
    }
    // The uploaded directory becomes a folder of the same name inside the
    // target (like `cp -r`); `canonicalize` gives `.`/`..` their real name.
    // A directory with no name of its own is a root: `/`, a drive (`D:\`)
    // or a network share (`\\NAS\share`); its contents go straight into
    // the target. (One whose path can't be resolved has none either, but
    // isn't known to be a root.)
    let canonical = local_dir.canonicalize();
    let is_root = canonical.as_ref().is_ok_and(|p| p.file_name().is_none());
    let top_name = canonical
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    // O2 Cloud's limits on names and depth: what doesn't fit is reported
    // and left out, rather than failing the whole upload halfway.
    let top_level = folder_level(root_parent, &existing_folders) + usize::from(top_name.is_some());
    if let Some(name) = &top_name {
        if let Some(problem) = crate::api::folder_name_problem(name) {
            return Err(O2Error::Invalid(format!(
                "can't upload {}: {}",
                name, problem
            )));
        }
        if top_level > crate::api::MAX_FOLDER_LEVEL {
            return Err(O2Error::Invalid(format!(
                "can't upload {} there: O2 Cloud allows at most {} levels of folders below the root",
                name,
                crate::api::MAX_FOLDER_LEVEL
            )));
        }
    }
    let mut entries = entries;
    let rejected = keep_within_o2_limits(&mut entries, local_dir, top_level);
    for (path, is_dir, reason) in &rejected {
        if *is_dir {
            crate::warn!(
                "  ⚠ Skipping {}/ and what's in it: {}",
                local_path_in(local_dir, path),
                reason
            );
        } else if reason.starts_with("the name") {
            crate::warn!(
                "  ⚠ Skipping {}: {}",
                local_path_in(local_dir, path),
                reason
            );
        }
    }
    let file_count = entries.iter().filter(|(_, is_dir)| !is_dir).count();
    renamed_by_o2_warnings(local_dir, &entries, opts.part_size);

    // --delete: what the cloud folder has that the directory doesn't,
    // worked out before anything is uploaded, so a plan beyond the limit
    // stops the run with nothing changed.
    let mut mirror_top: Option<u64> = None;
    // Why --delete won't delete this time, if found before uploading
    // (uploads still go: a backup keeps working).
    let mut mirror_withheld: Option<String> = None;
    // A root is mirrored into the target folder itself (where its
    // contents go): the half limit then applies however few files.
    let into_target = match (mirror, &top_name) {
        (Some(_), None) => {
            mirror_into_target(
                local_dir,
                is_root,
                is_root_folder(root_parent, &existing_folders),
            )
            .map_err(O2Error::Invalid)?;
            true
        }
        _ => false,
    };
    let limit_floor = if into_target { 0 } else { 20 };
    let plan: mirror::Plan = match (mirror, &top_name) {
        (None, _) => mirror::Plan::default(),
        (Some(_), None) if file_count == 0 => {
            return Err(O2Error::Invalid(format!(
                "{} has no files to upload: with --delete that would empty the cloud folder. \
                 Is it the right directory (a disk or share not mounted)?",
                local_dir.display()
            )))
        }
        (Some((_, explicit)), None) => {
            // Mirroring into a folder of the user's choosing, not one named
            // after the directory: one that holds nothing the directory
            // holds is most likely the wrong one.
            // Not lifted by --delete-max: a script that always passes it
            // would otherwise empty a wrong folder up to its limit.
            let _ = explicit;
            if !target_holds_its_copy(
                local_dir,
                &entries,
                root_parent,
                &existing_folders,
                &cloud_files,
            ) {
                return Err(O2Error::Invalid(format!(
                    "--delete: {} has no name of its own, so it is mirrored into the --folder \
                     given, and nothing in that folder has a name it has: is it the right \
                     folder? Give the folder its copy is in, or an empty one",
                    local_dir.display()
                )));
            }
            crate::warn!(
                "  ⚠ --delete: {} has no name of its own (a drive or a network share), so it is \
                 mirrored into the --folder given: what that folder has and it doesn't goes to \
                 the trash",
                local_dir.display()
            );
            mirror_top = Some(root_parent);
            let left_out: Vec<(PathBuf, bool)> =
                rejected.iter().map(|(p, d, _)| (p.clone(), *d)).collect();
            match mirror::plan(
                local_dir,
                &entries,
                &left_out,
                root_parent,
                &existing_folders,
                &cloud_files,
            ) {
                Ok(plan) => plan,
                Err(why) => {
                    mirror_withheld = Some(format!("nothing moved to the trash: {}", why));
                    mirror::Plan::default()
                }
            }
        }
        (Some(_), Some(name)) if crate::util::o2_renamed(name, true).is_some() => {
            return Err(O2Error::Invalid(format!(
                "--delete: O2 Cloud would store {} as {}, so it would never find its copy; \
                 rename the folder to {} first",
                name,
                crate::util::o2_renamed(name, true).unwrap_or_default(),
                crate::util::o2_steady_name(name, true).unwrap_or_default()
            )))
        }
        (Some(_), Some(name)) if crate::util::o2_name(name) != name.as_str() => {
            return Err(O2Error::Invalid(format!(
                "--delete: O2 Cloud would store {} without its emoji, so it could match \
                 another folder; rename it first",
                name
            )))
        }
        (Some(_), Some(_)) if file_count == 0 => {
            return Err(O2Error::Invalid(format!(
                "{} has no files to upload: with --delete that would empty its cloud folder. \
                 Is it the right directory (a disk not mounted)?",
                local_dir.display()
            )))
        }
        (Some(_), Some(name)) => match find_folder(&existing_folders, name, root_parent) {
            // Not in the cloud yet: nothing there to delete.
            None => mirror::Plan::default(),
            Some(top) => {
                mirror_top = Some(top);
                let left_out: Vec<(PathBuf, bool)> =
                    rejected.iter().map(|(p, d, _)| (p.clone(), *d)).collect();
                match mirror::plan(
                    local_dir,
                    &entries,
                    &left_out,
                    top,
                    &existing_folders,
                    &cloud_files,
                ) {
                    Ok(plan) => plan,
                    Err(why) => {
                        mirror_withheld = Some(format!("nothing moved to the trash: {}", why));
                        mirror::Plan::default()
                    }
                }
            }
        },
    };
    for note in &plan.kept {
        crate::warn!("  ⚠ --delete: {}", note);
    }
    for path in &plan.kept_renamed {
        crate::warn!(
            "  ⚠ --delete: {}: kept, O2 Cloud's copy of a local one whose name it changes",
            path
        );
    }
    if !plan.kept_renamed.is_empty() {
        crate::warn!(
            "  ⚠ --delete: those {} are kept as first uploaded: changes to the local ones don't \
             reach them until they're renamed (`o2cloud fix --apply`)",
            plan.kept_renamed.len()
        );
    }
    // Where the change log stands now: before deleting, what was added
    // since (from the web, another device) and isn't listed yet is known.
    let change_cursor = match (mirror_top, opts.dry_run) {
        (Some(_), false) if !plan.deletions.is_empty() => Some(client.change_cursor(auth).await?),
        _ => None,
    };
    // Files, counting those inside folders; and folders.
    let to_delete: usize = plan.deletions.iter().map(|d| d.files).sum();
    let folders_to_delete: usize = plan.deletions.iter().map(|d| d.folders).sum();
    if let Some((max, explicit)) = mirror {
        if let Some(message) = mirror_limit(&plan, max, explicit, limit_floor) {
            if !opts.dry_run {
                return Err(O2Error::Invalid(message));
            }
            crate::warn!("⚠ {}", message);
        }
    }
    // Local names that differ from a sibling's only in how their accents
    // are encoded: matched and uploaded as they are (see `accent_twins`).
    let twins = accent_twins(&entries);
    // O2 Cloud's folder limit: an upload that needs more folders than the
    // account has room for would stop at the last one it could create.
    // The trash counts too (only the folders it lists are known: what is
    // inside them counts as well, so this can only say too few).
    let new_folders = folders_to_create(
        local_dir,
        &entries,
        top_name.as_deref(),
        &existing_folders,
        root_parent,
        &twins,
    );
    if new_folders > 0 {
        let live = existing_folders.iter().filter(|f| f.name != "/").count();
        // Only as much of the trash as could make the difference.
        let room = crate::api::MAX_FOLDERS.saturating_sub(live + new_folders);
        let trashed = if live + new_folders > crate::api::MAX_FOLDERS {
            0
        } else {
            client
                .trash_folders_at_least(room + 1, auth)
                .await
                .unwrap_or(0)
        };
        if let Some(problem) = folder_limit_problem(live, trashed, new_folders) {
            if !opts.dry_run {
                return Err(O2Error::Invalid(problem));
            }
            crate::warn!("⚠ {}", problem);
        }
    }
    // --delete also takes the extra copies of a file there more than once
    // under its name; not when it holds back (two local names O2 Cloud
    // keeps as one would make the copies of one look like the other's).
    let with_delete = UploadOptions {
        trash_duplicates: mirror.is_some() && mirror_withheld.is_none(),
        ..opts.clone()
    };
    let opts = &with_delete;

    crate::events::emit(
        "start",
        serde_json::json!({
            "command": "upload-dir", "files": file_count, "bytes": total_size,
            "dry_run": opts.dry_run, "schema": crate::events::SCHEMA, "run": crate::log::run_id(),
        }),
    );
    crate::info!(
        "→ {} {} ({}) — {} files, {} dirs{}...",
        if opts.dry_run {
            "Checking (dry run)"
        } else {
            "Uploading"
        },
        local_dir.display(),
        format_size(total_size),
        file_count,
        entries.iter().filter(|(_, is_dir)| *is_dir).count() - 1, // -1 for root
        if extensions.is_empty() {
            String::new()
        } else {
            format!(" (only {})", only)
        },
    );

    // Map: local dir path → o2 folder id. The uploaded directory itself
    // becomes a folder of the same name inside the target (like `cp -r`);
    // `canonicalize` gives `.`/`..` their real name.
    // With --dry-run nothing is created: a folder that doesn't exist yet
    // is `None`, and everything in it is new.
    let mut folder_map: HashMap<PathBuf, Option<u64>> = HashMap::new();
    let top_id = match top_name {
        Some(name) if opts.dry_run => find_folder(&existing_folders, &name, root_parent),
        Some(name) => {
            Some(ensure_folder(client, auth, &existing_folders, &name, root_parent, false).await?)
        }
        // A root (`/`, a drive, a network share) has no name: its
        // contents go straight into the target.
        None => Some(root_parent),
    };
    folder_map.insert(local_dir.to_path_buf(), top_id);

    // Create folders first (breadth-first: parent must exist before child)
    let mut dirs: Vec<_> = entries.iter().filter(|(_, is_dir)| *is_dir).collect();
    dirs.sort_by_key(|(p, _)| p.as_os_str().len()); // shortest path first = parent first

    for (dir_path, _) in &dirs {
        if *dir_path == local_dir {
            continue;
        }
        let parent_local = dir_path.parent().unwrap();
        let parent_o2 = folder_map.get(parent_local).copied().unwrap_or(top_id);
        let name = dir_path.file_name().unwrap().to_string_lossy().into_owned();
        let folder_id = if opts.dry_run {
            parent_o2.and_then(|p| {
                find_folder_entry(&existing_folders, &name, p, twins.contains(dir_path))
                    .map(|f| f.id)
            })
        } else {
            let parent = parent_o2.unwrap_or(root_parent);
            let exact = twins.contains(dir_path);
            Some(ensure_folder(client, auth, &existing_folders, &name, parent, exact).await?)
        };
        folder_map.insert(dir_path.clone(), folder_id);
    }

    // Upload files, `opts.jobs` at a time.
    let files: Vec<(usize, &PathBuf, Option<u64>)> = entries
        .iter()
        .filter(|(_, is_dir)| !is_dir)
        .enumerate()
        .map(|(i, (file_path, _))| {
            let parent_local = file_path.parent().unwrap();
            let parent_o2 = folder_map.get(parent_local).copied().unwrap_or(top_id);
            (i, file_path, parent_o2)
        })
        .collect();
    let (existing, mdates, twins) = (&existing, &mdates, &twins);
    // The local files of each folder, by name (see `decide`).
    let mut local_names: HashMap<&Path, HashSet<String>> = HashMap::new();
    for (path, is_dir) in &entries {
        if let (false, Some(parent), Some(name)) = (*is_dir, path.parent(), path.file_name()) {
            local_names
                .entry(parent)
                .or_default()
                .insert(crate::util::match_key(&name.to_string_lossy()));
        }
    }
    let local_names = &local_names;
    // At a terminal, ask about each file the cloud has with another size
    // before uploading anything, so the run can then go on by itself.
    let mut answers: HashMap<usize, OnConflict> = HashMap::new();
    if opts.on_conflict == OnConflict::Ask && opts.skip_existing && !opts.dry_run {
        let mut for_all: Option<OnConflict> = None;
        for (i, file_path, parent_o2) in &files {
            let Ok(meta) = std::fs::metadata(file_path) else {
                continue;
            };
            let name = file_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name = existing.spelling(*parent_o2, &name, twins.contains(*file_path));
            if is_empty_image(&name, meta.len()) {
                continue;
            }
            let local_ms = meta.modified().ok().map(mtime_ms).unwrap_or(0);
            let none = HashSet::new();
            let siblings = file_path
                .parent()
                .and_then(|p| local_names.get(p))
                .unwrap_or(&none);
            let decision = decide(
                &name,
                meta.len(),
                local_ms,
                *parent_o2,
                existing,
                mdates,
                siblings,
                opts,
            );
            let Decision::Differs { cloud, size, .. } = decision else {
                continue;
            };
            let answer = match for_all {
                Some(policy) => policy,
                None => {
                    let cloud_ms = cloud.first().and_then(|id| mdates.get(id).copied());
                    let local = local_path_in(local_dir, file_path);
                    match ask_conflict(&local, meta.len(), local_ms, size, cloud_ms) {
                        Answer::Once(policy) => policy,
                        Answer::All(policy) => {
                            for_all = Some(policy);
                            policy
                        }
                        Answer::Quit => {
                            return Err(O2Error::Invalid(
                                "stopped at your request; nothing was uploaded".into(),
                            ))
                        }
                    }
                }
            };
            answers.insert(*i, answer);
        }
    }
    let answers = &answers;
    // Set when the session expires: the files not started yet are left
    // alone rather than each failing the same way.
    let expired = std::sync::atomic::AtomicBool::new(false);
    let expired = &expired;
    let bar = crate::ui::start(
        "Uploading",
        if opts.dry_run { 0 } else { file_count as u64 },
        total_size,
    );
    // What was uploaded or updated is listed as it happens on a run that
    // mirrors; with `-v` otherwise.
    let changes_by_default = opts.update;
    let mut results: Vec<(usize, serde_json::Value, Result<FileOutcome, O2Error>)> =
        futures_util::stream::iter(files)
            .map(|(i, file_path, parent_o2)| {
                let key = serde_json::json!({ "local": local_path_in(local_dir, file_path) });
                crate::events::track(key, 0, async move {
                    let name = file_path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    // The cloud's name for it (#84); output keeps the local
                    // one, as before.
                    let local_name = name.clone();
                    let name = existing.spelling(parent_o2, &name, twins.contains(file_path));
                    if expired.load(std::sync::atomic::Ordering::Relaxed) {
                        let result = serde_json::json!({
                            "local": local_path_in(local_dir, file_path),
                            "name": local_name,
                            "folderid": parent_o2,
                        });
                        return (i, result, Err(O2Error::SessionExpired));
                    }
                    let file_meta = tokio::fs::metadata(file_path).await.ok();
                    let file_meta_ok = file_meta.is_some();
                    let size = file_meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    let modified = file_meta.and_then(|m| m.modified().ok());
                    crate::events::set_size(size);

                    if !opts.dry_run {
                        crate::detail!(
                            "  [{}/{}] 📄 {} ({})",
                            i + 1,
                            file_count,
                            local_path_in(local_dir, file_path),
                            format_size(size)
                        );
                    }

                    let mut result = serde_json::json!({
                        "local": local_path_in(local_dir, file_path),
                        "name": local_name,
                        "folderid": parent_o2,
                        "size": size,
                    });
                    if file_meta_ok && is_empty_image(&name, size) {
                        crate::detail!(
                            "  ∅ {} is empty: skipped (O2 Cloud rejects empty images)",
                            local_path_in(local_dir, file_path)
                        );
                        result["empty"] = true.into();
                        if opts.dry_run {
                            result["dry_run"] = true.into();
                        }
                        let empty = Uploaded {
                            ids: Vec::new(),
                            parts: 0,
                            skipped: 0,
                            empty: true,
                            sent: Vec::new(),
                            trashed: Vec::new(),
                            duplicates: Vec::new(),
                        };
                        return (i, result, Ok(FileOutcome::Uploaded(empty)));
                    }
                    // What was answered for this file, if asked.
                    let policy = answers.get(&i).copied().unwrap_or(opts.on_conflict);
                    let file_opts = UploadOptions {
                        on_conflict: policy,
                        ..opts.clone()
                    };
                    let opts = &file_opts;
                    let local_ms = modified.map(mtime_ms).unwrap_or(0);
                    let decision = (opts.skip_existing || opts.dry_run).then(|| {
                        let siblings = file_path.parent().and_then(|p| local_names.get(p));
                        let none = HashSet::new();
                        let siblings = siblings.unwrap_or(&none);
                        decide(
                            &name, size, local_ms, parent_o2, existing, mdates, siblings, opts,
                        )
                    });
                    let local = local_path_in(local_dir, file_path);
                    if crate::log::enabled(crate::log::Level::Debug) {
                        let (label, cloud) = match &decision {
                            Some(Decision::Changed { old }) => ("update", old.clone()),
                            Some(Decision::Older { cloud }) => ("older", cloud.clone()),
                            Some(Decision::Differs { cloud, .. }) => ("differs", cloud.clone()),
                            Some(d) => (d.label(), Vec::new()),
                            None => ("upload", Vec::new()),
                        };
                        let cloud_ms: Vec<Option<u64>> =
                            cloud.iter().map(|id| mdates.get(id).copied()).collect();
                        crate::log::debug(
                            "decide",
                            label,
                            serde_json::json!({
                                "local": local, "size": size, "local_ms": local_ms,
                                "folder": parent_o2, "cloud": cloud, "cloud_ms": cloud_ms,
                                "policy": format!("{:?}", policy).to_lowercase(),
                            }),
                        );
                    }
                    if let (true, Some(decision)) = (opts.dry_run, &decision) {
                        match &decision {
                            Decision::New => say_change(opts.update, &format!("  + {}", local)),
                            Decision::Changed { .. } => {
                                // Only with --update or --on-conflict overwrite:
                                // a replacement is always said.
                                crate::info!("  ↻ {} (changed locally)", local)
                            }
                            Decision::Resume => {
                                say_change(opts.update, &format!("  … {} (parts missing)", local))
                            }
                            Decision::Differs { .. } if policy == OnConflict::Skip => {
                                crate::detail!(
                                    "  ≠ {} (another size than in the cloud: left alone)",
                                    local
                                )
                            }
                            // As the real run warns of it.
                            Decision::Differs { .. } => crate::info!(
                                "  ≠ {} (another size than in the cloud: a conflict, see \
                                 --on-conflict)",
                                local
                            ),
                            Decision::Unchanged => crate::detail!("  = {} (already there)", local),
                            Decision::Older { .. } => {
                                crate::detail!("  = {} (older locally: left alone)", local)
                            }
                        }
                        result["action"] = decision.label().into();
                        result["dry_run"] = true.into();
                        // A resumed file's parts that are there twice:
                        // the extra copies the real run moves to the trash.
                        if let (Decision::Resume | Decision::Unchanged, Some(folder)) =
                            (decision, parent_o2)
                        {
                            let pieces = upload_pieces(&name, size, opts.part_size);
                            // A file there more than once under its name,
                            // all alike (see `extra_file_copies`).
                            if pieces.as_ref().is_ok_and(|p| p.len() == 1)
                                && matches!(decision, Decision::Unchanged)
                            {
                                let local = modified.map(mtime_ms);
                                let extra =
                                    extra_file_copies(&name, folder, size, local, existing);
                                if !extra.is_empty() {
                                    let ids = extra
                                        .iter()
                                        .map(u64::to_string)
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    crate::detail!(
                                        "    (there {} times, all alike: {} the extra copies, \
                                         ids {})",
                                        extra.len() + 1,
                                        if opts.trash_duplicates {
                                            "would trash"
                                        } else {
                                            "--delete would trash"
                                        },
                                        ids
                                    );
                                    result["duplicates"] = extra.into();
                                }
                            }
                            if let Some(pieces) = pieces.as_ref().ok().filter(|p| p.len() > 1) {
                                let extra = extra_part_copies(&name, pieces, folder, existing);
                                if !extra.is_empty() {
                                    crate::detail!(
                                        "    (parts there twice: would trash the extra copies {:?})",
                                        extra
                                    );
                                    result["duplicates"] = extra.into();
                                }
                            }
                        }
                        match decision {
                            Decision::Changed { old } => result["replaces"] = old.clone().into(),
                            // The cloud's copy, as in the real run.
                            Decision::Older { cloud } if cloud.len() > 1 => {
                                result["parts"] = cloud.clone().into()
                            }
                            Decision::Differs {
                                cloud, parts: true, ..
                            } => result["parts"] = cloud.clone().into(),
                            Decision::Older { cloud } | Decision::Differs { cloud, .. }
                                if !cloud.is_empty() =>
                            {
                                result["id"] = cloud[0].into()
                            }
                            _ => {}
                        }
                        let label = match decision {
                            Decision::Differs { .. } if policy != OnConflict::Skip => {
                                result["action"] = "conflict".into();
                                "conflict"
                            }
                            d => d.label(),
                        };
                        return (i, result, Ok(FileOutcome::Planned(label)));
                    }
                    let folder = parent_o2.unwrap_or(root_parent);
                    // A part there more than once, not all of this file:
                    // said as such, with the copies' IDs.
                    let repeated = match (&decision, parent_o2) {
                        (Some(Decision::Differs { .. }), Some(f)) if policy != OnConflict::Skip => {
                            repeated_parts_problem(&name, size, local_ms, f, existing, opts)
                        }
                        _ => None,
                    };
                    let replacing = matches!(decision, Some(Decision::Changed { .. }));
                    let uploaded = match decision {
                        _ if repeated.is_some() => {
                            Err(O2Error::Conflict(repeated.clone().unwrap_or_default()))
                        }
                        Some(Decision::Changed { old }) => {
                            crate::detail!("  ↻ {} changed locally: replacing the cloud's copy…", local);
                            replace_file(
                                client, auth, file_path, &name, size, modified, folder, opts, &old,
                            )
                            .await
                            .map(|up| FileOutcome::Updated(up, old))
                        }
                        Some(Decision::Older { cloud }) => {
                            crate::detail!(
                                "  = {} is older locally than in the cloud: left alone",
                                local
                            );
                            Ok(FileOutcome::Older(cloud))
                        }
                        Some(Decision::Differs { cloud, parts, .. })
                            if policy == OnConflict::Skip =>
                        {
                            crate::detail!(
                                "  ≠ {} has another size than in the cloud: left alone",
                                local
                            );
                            Ok(FileOutcome::Differs(cloud, parts))
                        }
                        Some(Decision::Differs {
                            cloud,
                            parts,
                            size: cloud_size,
                        }) => {
                            crate::warn!(
                                "  ≠ {} has another size than in the cloud ({} there, {} here): \
                             not uploaded",
                                local,
                                format_size(cloud_size),
                                format_size(size)
                            );
                            let cloud_ms = cloud.first().and_then(|id| mdates.get(id).copied());
                            result["modified"] = format_date_iso(Some(local_ms));
                            Ok(FileOutcome::Conflict(cloud, parts, cloud_size, cloud_ms))
                        }
                        _ => upload_local_file(
                            client,
                            auth,
                            file_path,
                            &name,
                            size,
                            modified,
                            folder,
                            existing,
                            opts,
                            &mut Vec::new(),
                            Some(&local),
                        )
                        .await
                        .map(FileOutcome::Uploaded),
                    };
                    match &uploaded {
                        Err(O2Error::SessionExpired) => {
                            if !expired.swap(true, std::sync::atomic::Ordering::Relaxed) {
                                crate::warn!("  ✗ The session expired while uploading {}", local);
                            }
                        }
                        Err(e) => {
                            let e = crate::redact::text(&e.to_string());
                            crate::warn!(
                                "  ⚠ Upload failed for {}{}: {}",
                                local,
                                if replacing { " (replacing the cloud's copy)" } else { "" },
                                e
                            );
                            crate::log::warn(
                                "upload-dir",
                                "file failed",
                                serde_json::json!({ "local": local, "error": e }),
                            );
                        }
                        Ok(_) => {}
                    }
                    // What was sent, whole, in this run.
                    if matches!(
                        &uploaded,
                        Ok(FileOutcome::Updated(..)) | Ok(FileOutcome::Uploaded(_))
                    ) {
                        if let Some(sha) = crate::events::sha256(size) {
                            result["sha256"] = sha.into();
                        }
                    }
                    (i, result, uploaded)
                })
            })
            // Each file, as it finishes, for the progress bar.
            .map(|file| async move {
                let mut done = file.await;
                describe(&mut done.1, &done.2);
                if let Some(line) = change_line(&done.2, done.1["local"].as_str().unwrap_or("?")) {
                    // A replacement is always said (--on-conflict
                    // overwrite does it without --update too).
                    let replaced = matches!(done.2, Ok(FileOutcome::Updated(..)));
                    say_change(changes_by_default || replaced, &line);
                }
                crate::events::emit("file", done.1.clone());
                let (_, result, outcome) = &done;
                let moved = match outcome {
                    Ok(FileOutcome::Updated(..)) => true,
                    Ok(FileOutcome::Uploaded(up)) => !up.empty && up.skipped < up.ids.len(),
                    _ => false,
                };
                crate::ui::file_done(result["size"].as_u64().unwrap_or(0), moved);
                // Kept only for --json: for 288k files they'd take
                // hundreds of MB.
                if !json {
                    done.1 = serde_json::Value::Null;
                }
                done
            })
            .buffer_unordered(opts.jobs.max(1))
            .collect()
            .await;
    drop(bar);
    results.sort_by_key(|(i, _, _)| *i);

    // One entry per file for `--json`, failed uploads included.
    let (mut succeeded, mut skipped, mut failed, mut not_done) = (0usize, 0usize, 0usize, 0usize);
    let (mut empty_images, mut updated, mut older, mut differs) = (0usize, 0usize, 0usize, 0usize);
    let mut conflicts = 0usize;
    // What this run put in the cloud, for the next listing (see below).
    let mut uploaded_ids: Vec<crate::cache::CachedItem> = Vec::new();
    // What this run moved to the trash itself (extra copies, replaced
    // files): not changes made by someone else.
    let mut trashed_ids: HashSet<u64> = HashSet::new();
    // Files there more than once under their name, all alike, left so.
    let mut duplicated = 0usize;
    let mut planned: HashMap<&'static str, usize> = HashMap::new();
    let results: Vec<serde_json::Value> = results
        .into_iter()
        .map(|(_, result, uploaded)| {
            match &uploaded {
                Ok(FileOutcome::Uploaded(up)) if up.empty => empty_images += 1,
                Ok(FileOutcome::Uploaded(up)) => {
                    if up.skipped == up.ids.len() {
                        skipped += 1;
                    } else {
                        succeeded += 1;
                    }
                    uploaded_ids.extend(up.sent.iter().cloned());
                    trashed_ids.extend(up.trashed.iter().copied());
                    duplicated += usize::from(!up.duplicates.is_empty());
                }
                Ok(FileOutcome::Updated(up, old)) => {
                    updated += 1;
                    uploaded_ids.extend(up.sent.iter().cloned());
                    trashed_ids.extend(up.trashed.iter().chain(old).copied());
                }
                Ok(FileOutcome::Older(_)) => older += 1,
                Ok(FileOutcome::Differs(..)) => differs += 1,
                Ok(FileOutcome::Planned(label)) => *planned.entry(label).or_default() += 1,
                Ok(FileOutcome::Conflict(..)) => conflicts += 1,
                Err(O2Error::SessionExpired) => not_done += 1,
                Err(_) => failed += 1,
            }
            result
        })
        // Kept only for --json: on a large folder they take hundreds of MB.
        .filter(|_| json)
        .collect();
    let beyond_limits: Vec<serde_json::Value> = rejected
        .iter()
        .filter(|(_, is_dir, _)| !is_dir)
        .map(|(path, _, reason)| {
            let mut entry = serde_json::json!({
                "local": local_path_in(local_dir, path),
                "name": path.file_name().map(|n| n.to_string_lossy().into_owned()),
                "error": reason,
                "action": "failed",
            });
            if opts.dry_run {
                entry["dry_run"] = true.into();
            }
            entry
        })
        .collect();
    for entry in &beyond_limits {
        crate::events::emit("file", entry.clone());
    }
    let mut results = results;
    if opts.dry_run {
        for d in &plan.deletions {
            say_change(
                opts.update,
                &format!("  − {}{}", d.path, if d.is_folder { "/" } else { "" }),
            );
            let entry = deletion_entry(d, "delete", true);
            crate::events::emit("file", entry.clone());
            if json {
                results.push(entry);
            }
        }
        let n = |k| planned.get(k).copied().unwrap_or(0);
        let mut summary = serde_json::json!({
            "dry_run": true, "upload": n("upload"), "update": n("update"),
            "resume": n("resume"), "unchanged": n("unchanged"), "older": n("older"),
            "differs": n("differs"), "conflicts": n("conflict"), "empty": empty_images,
            "beyond_limits": beyond_limits.len(), "new_folders": new_folders,
        });
        if mirror.is_some() {
            summary["delete"] = to_delete.into();
            summary["delete_folders"] = folders_to_delete.into();
        }
        crate::events::emit("summary", summary);
        crate::info!(
            "Dry run: {} to upload, {} to update, {} to resume, {} unchanged, {} older locally, \
             {}{} empty image(s), {} beyond O2 Cloud's limits; nothing was changed.",
            n("upload"),
            n("update"),
            n("resume"),
            n("unchanged"),
            n("older"),
            match (n("differs"), n("conflict")) {
                (0, 0) => String::new(),
                (d, 0) => format!("{} of another size (left alone), ", d),
                (_, c) => format!("{} of another size (conflicts: see --on-conflict), ", c),
            },
            empty_images,
            beyond_limits.len()
        );
        if let Some(why) = &mirror_withheld {
            crate::warn!("⚠ --delete: {}", why);
        }
        if mirror.is_some() {
            crate::info!(
                "  --delete would move to the trash {} file(s) and {} folder(s) \
                 the cloud folder has and {} doesn't",
                to_delete,
                folders_to_delete,
                local_dir.display(),
            );
        }
        if json {
            results.extend(beyond_limits);
            print_json(&serde_json::Value::Array(results));
        }
        return Ok(());
    }

    // --delete, once the uploads are done: not if one failed, was a
    // conflict or was left out for O2 Cloud's limits (a renamed folder
    // that didn't go up would lose both copies), nor if the session
    // expired (the run carries on next time). Planned again first, on
    // fresh listings and a fresh look at the directory: only what both
    // plans agree on goes, so nothing changed meanwhile (on the web,
    // locally) is deleted on an old plan. What is held back is said, and
    // makes the run end as partial (exit 6).
    let (mut deleted, mut deleted_folders, mut delete_failed) = (0usize, 0usize, 0usize);
    let mut session_lost = false;
    let mut withheld: Vec<String> = mirror_withheld.into_iter().collect();
    if let (Some((max, explicit)), Some(top)) = (mirror, mirror_top) {
        let left_out = rejected.len();
        if plan.deletions.is_empty() || not_done > 0 {
        } else if failed > 0 || conflicts > 0 || left_out > 0 {
            withheld.push(format!(
                "nothing moved to the trash, as {} file(s) failed to upload, were conflicts or \
                 were left out for O2 Cloud's limits; fix those and run again",
                failed + conflicts + left_out
            ));
        } else {
            match replan(client, auth, local_dir, top).await {
                Err(O2Error::SessionExpired) => session_lost = true,
                Err(e) => withheld.push(format!(
                    "nothing moved to the trash: couldn't check the account again ({})",
                    e
                )),
                Ok((fresh, folders_now, media_now)) => {
                    let fresh_set: HashSet<&mirror::Deletion> = fresh.deletions.iter().collect();
                    let mut agreed: Vec<&mirror::Deletion> = plan
                        .deletions
                        .iter()
                        .filter(|d| fresh_set.contains(d))
                        .collect();
                    if agreed.len() < plan.deletions.len() {
                        withheld.push(format!(
                            "{} planned deletion(s) changed meanwhile and were kept; run again \
                             to see them",
                            plan.deletions.len() - agreed.len()
                        ));
                    }
                    // What changed in the account since the plan, other
                    // than this run's uploads (the change log knows of an
                    // upload or a move in 2–5 s, listings in up to a
                    // minute: it waits 10 s first). A file changed is not
                    // deleted on what the plan knew of it; and as a new or
                    // moved file could be inside a folder to delete,
                    // folders stay if anything changed.
                    if change_cursor.is_some() && !agreed.is_empty() {
                        if agreed.iter().any(|d| d.is_folder) {
                            crate::detail!(
                                "  … checking the account for changes before deleting folders"
                            );
                            tokio::time::sleep(crate::testing::wait(
                                std::time::Duration::from_secs(10),
                            ))
                            .await;
                        }
                        let ours: HashSet<u64> = uploaded_ids
                            .iter()
                            .map(|u| u.id)
                            .chain(trashed_ids.iter().copied())
                            .collect();
                        let listed: HashSet<u64> = media_now.iter().map(|m| m.id).collect();
                        let cursor = change_cursor.unwrap_or(0);
                        // Since the plan exactly (the cursor is the
                        // server's own time); and, for what isn't listed
                        // yet, from a minute before (an upload just before
                        // the plan can take seconds to reach the log).
                        let since_plan = client.changed_since(cursor, false, auth).await;
                        let around_plan = client.changed_since(cursor, true, auth).await;
                        match (since_plan, around_plan) {
                            (Ok((changed, unknown)), Ok((around, unknown_around))) => {
                                let others: HashSet<u64> = changed
                                    .into_iter()
                                    .filter(|id| !ours.contains(id))
                                    .collect();
                                let unlisted = around
                                    .iter()
                                    .filter(|id| !ours.contains(id) && !listed.contains(id))
                                    .count();
                                let before = agreed.len();
                                agreed.retain(|d| d.is_folder || !others.contains(&d.id));
                                if agreed.len() < before {
                                    withheld.push(format!(
                                        "{} file(s) changed in the account meanwhile and were kept",
                                        before - agreed.len()
                                    ));
                                }
                                let changed_anything =
                                    unknown || unknown_around || !others.is_empty() || unlisted > 0;
                                if changed_anything && agreed.iter().any(|d| d.is_folder) {
                                    agreed.retain(|d| !d.is_folder);
                                    withheld.push(
                                        "folders were kept: files were added, moved or changed \
                                         in the account meanwhile and could be inside them; run \
                                         again when nothing else is changing"
                                            .to_string(),
                                    );
                                }
                            }
                            (Err(O2Error::SessionExpired), _)
                            | (_, Err(O2Error::SessionExpired)) => session_lost = true,
                            (Err(e), _) | (_, Err(e)) => {
                                agreed.retain(|d| !d.is_folder);
                                withheld.push(format!(
                                    "folders were kept: couldn't ask the account what changed ({})",
                                    e
                                ));
                            }
                        }
                    }
                    if let Some(message) = mirror_limit(&fresh, max, explicit, limit_floor) {
                        withheld.push(format!("{}; nothing moved to the trash", message));
                    } else if !session_lost {
                        // Folders first, as `rm -r` does (their files, then
                        // them), then the files, in batches, each said as
                        // it goes.
                        for d in agreed.iter().filter(|d| d.is_folder) {
                            match delete_folder(client, auth, d.id, &folders_now, &media_now, true)
                                .await
                            {
                                Ok(()) => {
                                    deleted += d.files;
                                    deleted_folders += d.folders;
                                    report_deletion(d, "deleted", None, json, &mut results);
                                }
                                Err(O2Error::SessionExpired) => {
                                    session_lost = true;
                                    break;
                                }
                                Err(e) => {
                                    delete_failed += 1;
                                    let e = e.map_message(|e| {
                                        format!(
                                        "{} (some of what it holds may be in the trash already)",
                                        e
                                    )
                                    });
                                    report_deletion(d, "failed", Some(&e), json, &mut results);
                                }
                            }
                        }
                        let files: Vec<&&mirror::Deletion> =
                            agreed.iter().filter(|d| !d.is_folder).collect();
                        for batch in files.chunks(200) {
                            if session_lost {
                                break;
                            }
                            let ids: Vec<u64> = batch.iter().map(|d| d.id).collect();
                            match delete_files_batched(client, auth, &ids).await {
                                Ok(()) => {
                                    deleted += ids.len();
                                    for d in batch {
                                        report_deletion(d, "deleted", None, json, &mut results);
                                    }
                                }
                                Err(O2Error::SessionExpired) => session_lost = true,
                                Err(e) => {
                                    delete_failed += ids.len();
                                    for d in batch {
                                        report_deletion(d, "failed", Some(&e), json, &mut results);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if session_lost {
            withheld
                .push("the session expired before the deletions were done; run again".to_string());
        }
        for why in &withheld {
            crate::warn!("⚠ --delete: {}", why);
        }
    }
    let mut summary = serde_json::json!({
        "files": file_count, "uploaded": succeeded, "skipped": skipped,
        "updated": updated, "older": older, "differs": differs, "conflicts": conflicts,
        "empty": empty_images, "failed": failed + rejected.iter().filter(|r| !r.1).count(),
        "not_done": not_done,
    });
    if mirror.is_some() {
        summary["deleted"] = deleted.into();
        summary["deleted_folders"] = deleted_folders.into();
        summary["delete_failed"] = delete_failed.into();
        summary["delete_withheld"] = withheld.clone().into();
    }
    crate::events::emit("summary", summary);
    crate::log::info(
        "upload-dir",
        "done",
        serde_json::json!({
            "files": file_count, "uploaded": succeeded, "skipped": skipped,
            "updated": updated, "older": older, "differs": differs, "conflicts": conflicts,
            "empty": empty_images, "failed": failed, "beyond_limits": rejected.len(),
            "not_done": not_done, "dry_run": opts.dry_run,
        }),
    );
    // Listings take up to a minute to include new uploads: the next
    // listing asks for these by ID, so a run right after this one (after
    // the session expired, say) doesn't upload them again.
    if duplicated > 0 && !opts.trash_duplicates {
        crate::warn!(
            "  ⚠ {} file(s) are in the cloud folder more than once under their name, all alike \
             (two uploads at the same time can do that, see above); {}",
            duplicated,
            if mirror.is_some() {
                "--delete was held back, so they were left: move the extra copies to the trash \
                 with `o2cloud rm <id>`"
            } else {
                "--update --delete would move the extra copies to the trash, or do it with \
                 `o2cloud rm <id>`"
            }
        );
    }
    crate::cache::note_uploaded(&auth.msisdn, &uploaded_ids);
    let too_big = rejected.iter().filter(|(_, is_dir, _)| !is_dir).count();
    if too_big > 0 {
        crate::warn!(
            "⚠ {} file(s) not uploaded: beyond O2 Cloud's limits on names or folder depth",
            too_big
        );
    }
    if skipped_entries > 0 {
        crate::info!(
            "  (skipped {} hidden or system files/dirs: .git, .DS_Store, Thumbs.db, etc.)",
            skipped_entries
        );
    }
    if skipped > 0 {
        crate::info!("  ({} file(s) were already uploaded)", skipped);
    }
    if older > 0 {
        crate::info!(
            "  ({} file(s) are older locally than in the cloud; left alone)",
            older
        );
    }
    if conflicts > 0 {
        crate::warn!(
            "⚠ {} file(s) have another size than in the cloud and weren't uploaded; \
             run again with --on-conflict overwrite to replace the cloud's copies, or \
             --on-conflict skip to leave them",
            conflicts
        );
    }
    if differs > 0 {
        crate::info!(
            "  ({} file(s) have another size than in the cloud; left alone. \
             --on-conflict overwrite replaces the cloud's copies)",
            differs
        );
    }
    if updated > 0 {
        crate::info!(
            "↻ Updated {} changed file(s); their old versions are in the trash",
            updated
        );
    }
    if empty_images > 0 {
        crate::info!(
            "  ({} empty image(s) skipped: O2 Cloud rejects empty .{} files)",
            empty_images,
            REJECTED_IF_EMPTY.join(", .")
        );
    }
    if failed > 0 {
        crate::warn!("⚠ {} file(s) failed to upload", failed);
    }
    if deleted + deleted_folders > 0 {
        crate::info!(
            "🗑 Moved {} file(s) and {} folder(s) no longer in {} to O2 Cloud's trash",
            deleted,
            deleted_folders,
            local_dir.display()
        );
    }
    if delete_failed > 0 {
        crate::warn!(
            "⚠ {} file(s) or folder(s) couldn't be moved to the trash",
            delete_failed
        );
    }
    crate::info!(
        "{} Uploaded {} file(s) from {}{}",
        if failed + too_big + not_done > 0 {
            "⚠"
        } else {
            "✓"
        },
        succeeded,
        local_dir.display(),
        if updated > 0 {
            format!(", and updated {}", updated)
        } else {
            String::new()
        }
    );
    if not_done > 0 {
        crate::warn!(
            "✗ {} file(s) not uploaded: the session expired. Run the same command \
             again to log in and carry on.",
            not_done
        );
    }
    if json {
        results.extend(beyond_limits);
        print_json(&serde_json::Value::Array(results));
    }

    if not_done > 0 || session_lost {
        return Err(O2Error::SessionExpired);
    }
    let failed = failed + too_big;
    if failed > 0 {
        return Err(O2Error::Partial(format!(
            "{} of {} files failed to upload",
            failed,
            file_count + too_big
        )));
    }
    if conflicts > 0 {
        return Err(O2Error::Conflict(format!(
            "{} file(s) have another size than in the cloud and weren't uploaded",
            conflicts
        )));
    }
    if delete_failed > 0 {
        return Err(O2Error::Partial(format!(
            "{} file(s) or folder(s) couldn't be moved to the trash",
            delete_failed
        )));
    }
    if !withheld.is_empty() {
        return Err(O2Error::Partial(format!(
            "--delete didn't finish: {}",
            withheld.join("; ")
        )));
    }
    Ok(())
}

/// The account's files as `mirror::plan` takes them (those with no
/// folder are in the root).
fn cloud_files_of(
    media: &[crate::api::MediaItem],
    folders: &[crate::api::FolderEntry],
) -> Vec<mirror::CloudFile> {
    let root = folders.iter().find(|f| f.name == "/").map(|f| f.id);
    media
        .iter()
        .filter_map(|m| {
            Some(mirror::CloudFile {
                id: m.id,
                folder: m.folderid.or(root)?,
                name: m.name.clone()?,
            })
        })
        .collect()
}

/// Why `plan` is beyond what `--delete` may do: more than `max` files and
/// folders, or, unless `--delete-max` was given (`explicit`), more than
/// half the cloud folder's files.
fn mirror_limit(plan: &mirror::Plan, max: usize, explicit: bool, floor: usize) -> Option<String> {
    let items = plan.items();
    let files: usize = plan.deletions.iter().map(|d| d.files).sum();
    if items > max {
        return Some(format!(
            "--delete would move {} files and folders to the trash, more than {} \
             (--delete-max): check the list with --dry-run -v, and if it is right run again \
             with --delete-max {}",
            items, max, items
        ));
    }
    if !explicit && items > floor && files * 2 > plan.cloud_files {
        return Some(format!(
            "--delete would move {} of the cloud folder's {} files to the trash, more than \
             half: check the list with --dry-run -v, and if it is right run again with \
             --delete-max {}",
            files, plan.cloud_files, items
        ));
    }
    None
}

/// Whether the folder a drive or share is mirrored into (`target`) is
/// empty or holds something with the name of something at the top of the
/// directory: otherwise it is most likely the wrong folder.
fn target_holds_its_copy(
    local_dir: &Path,
    entries: &[(PathBuf, bool)],
    target: u64,
    folders: &[crate::api::FolderEntry],
    files: &[mirror::CloudFile],
) -> bool {
    let local_top: HashSet<String> = entries
        .iter()
        .filter(|(p, _)| p.parent() == Some(local_dir))
        .filter_map(|(p, _)| p.file_name())
        .map(|n| crate::util::match_key(&n.to_string_lossy()).to_lowercase())
        .collect();
    let mut cloud_top = folders
        .iter()
        .filter(|f| f.parentid == target && f.id != target)
        .map(|f| crate::util::match_key(&f.name).to_lowercase())
        .chain(
            files
                .iter()
                .filter(|f| f.folder == target)
                .map(|f| crate::util::match_key(&f.name).to_lowercase()),
        )
        .peekable();
    cloud_top.peek().is_none() || cloud_top.any(|n| local_top.contains(&n))
}

/// Whether `--delete` can mirror a directory with no name of its own into
/// the target folder itself: only a root (`/`, a drive, a network share;
/// not one whose path couldn't be resolved), and never into the account's
/// root, which it would empty of everything else (#71).
fn mirror_into_target(
    local_dir: &Path,
    is_root: bool,
    target_is_account_root: bool,
) -> Result<(), String> {
    if !is_root {
        return Err(format!(
            "--delete: couldn't tell the name of {}, to mirror it; check that the path exists",
            local_dir.display()
        ));
    }
    if target_is_account_root {
        return Err(format!(
            "--delete: {} has no name of its own (a drive or a network share's root), so its \
             contents go straight into the --folder given, which can't be the account's root \
             with --delete: give the folder to mirror it into, e.g. --folder /Backup",
            local_dir.display()
        ));
    }
    Ok(())
}

/// `mirror::plan` again, on the directory as it is now and the account
/// as the server lists it now (no cache), with those listings.
async fn replan(
    client: &O2Client,
    auth: &AuthConfig,
    local_dir: &Path,
    top: u64,
) -> Result<
    (
        mirror::Plan,
        Vec<crate::api::FolderEntry>,
        Vec<crate::api::MediaItem>,
    ),
    O2Error,
> {
    let dir = local_dir.to_path_buf();
    let entries = spawn_blocking_io(move || {
        let mut entries = Vec::new();
        let mut skipped = 0;
        walk_dir(&dir, &mut entries, &mut skipped)?;
        Ok(entries)
    })
    .await?;
    let folders = client.get_all_folders(auth).await?;
    let media = client.get_all_media_uncached(auth).await?;
    let files = cloud_files_of(&media, &folders);
    let plan =
        mirror::plan(local_dir, &entries, &[], top, &folders, &files).map_err(O2Error::Invalid)?;
    Ok((plan, folders, media))
}

/// Say, and add to `--json`, what became of a `--delete`.
fn report_deletion(
    d: &mirror::Deletion,
    action: &str,
    error: Option<&O2Error>,
    json: bool,
    results: &mut Vec<serde_json::Value>,
) {
    let shown = format!("{}{}", d.path, if d.is_folder { "/" } else { "" });
    let mut entry = deletion_entry(d, action, false);
    match error {
        None => crate::info!("  🗑 {}", shown),
        Some(e) => {
            crate::warn!("  ⚠ Couldn't move {} to the trash: {}", shown, e);
            entry["error"] = e.to_string().into();
        }
    }
    crate::events::emit("file", entry.clone());
    if json {
        results.push(entry);
    }
}

/// A `--delete` entry for `--json` and `--json-lines`.
fn deletion_entry(d: &mirror::Deletion, action: &str, dry_run: bool) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "action": action,
        "cloud": d.path,
        "id": d.id,
        "folder": d.is_folder,
        "files": d.files,
        "folders": d.folders,
    });
    if dry_run {
        entry["dry_run"] = true.into();
    }
    entry
}

/// The line `upload-dir` prints for a file it changed in the cloud:
/// `+ path` for one uploaded (in parts, or resumed, said), `↻ path` for
/// one updated. `None` for the rest: already there, left alone, empty,
/// failed (failures and conflicts are warnings of their own).
fn change_line(outcome: &Result<FileOutcome, O2Error>, local: &str) -> Option<String> {
    let parts = |up: &Uploaded| match (up.parts, up.skipped) {
        (0, _) => String::new(),
        (n, 0) => format!(" ({} parts)", n),
        (n, skipped) => format!(
            " (resumed: {} of {} parts sent)",
            n.saturating_sub(skipped),
            n
        ),
    };
    match outcome {
        // An empty image has no IDs: nothing was sent.
        Ok(FileOutcome::Uploaded(up)) if up.skipped < up.ids.len() => {
            Some(format!("  + {}{}", local, parts(up)))
        }
        Ok(FileOutcome::Updated(up, _)) => Some(format!("  ↻ {}{}", local, parts(up))),
        _ => None,
    }
}

/// Print a change line: by default on a run that mirrors (`--update`),
/// where seeing what changed is the point; else with `-v`, so a first
/// upload of many files doesn't print a line each.
fn say_change(by_default: bool, line: &str) {
    if crate::ui::level() >= if by_default { 1 } else { 2 } {
        crate::ui::line(line);
    }
}

/// Fill in an `upload-dir` entry from what became of its file: `action`,
/// `skipped`, the IDs (`id` or `parts`, and `ids` always), and what
/// else the outcome says (`replaced`, `cloud`, `error`).
fn describe(result: &mut serde_json::Value, outcome: &Result<FileOutcome, O2Error>) {
    let set_ids = |result: &mut serde_json::Value, ids: &[u64], in_parts: bool| {
        if in_parts {
            result["parts"] = ids.to_vec().into();
        } else if let Some(id) = ids.first() {
            result["id"] = (*id).into();
        }
    };
    match outcome {
        Ok(FileOutcome::Uploaded(up)) if up.empty => {
            result["skipped"] = true.into();
            result["action"] = "empty".into();
        }
        Ok(FileOutcome::Uploaded(up)) => {
            let all_skipped = up.skipped == up.ids.len();
            result["skipped"] = all_skipped.into();
            result["action"] = if all_skipped { "skipped" } else { "uploaded" }.into();
            set_ids(result, &up.ids, up.parts > 0);
            if !up.trashed.is_empty() {
                result["duplicates_trashed"] = up.trashed.clone().into();
            }
            if !up.duplicates.is_empty() {
                result["duplicates"] = up.duplicates.clone().into();
            }
        }
        Ok(FileOutcome::Updated(up, old)) => {
            result["skipped"] = false.into();
            result["action"] = "updated".into();
            result["replaced"] = old.clone().into();
            set_ids(result, &up.ids, up.parts > 0);
        }
        // The cloud's copy, as `skipped` entries have.
        Ok(FileOutcome::Older(cloud)) => {
            result["skipped"] = true.into();
            result["action"] = "older".into();
            set_ids(result, cloud, cloud.len() > 1);
        }
        Ok(FileOutcome::Differs(cloud, in_parts)) => {
            result["skipped"] = true.into();
            result["action"] = "differs".into();
            set_ids(result, cloud, *in_parts);
        }
        Ok(FileOutcome::Planned(_)) => {}
        Ok(FileOutcome::Conflict(cloud, in_parts, cloud_size, cloud_ms)) => {
            result["skipped"] = true.into();
            result["action"] = "conflict".into();
            let mut there = serde_json::json!({
                "size": cloud_size,
                "modified": format_date_iso(*cloud_ms),
            });
            set_ids(&mut there, cloud, *in_parts);
            result["cloud"] = there;
        }
        Err(e) => {
            result["error"] = crate::redact::text(&e.to_string()).into();
            result["action"] = "failed".into();
        }
    }
    // Always a list of IDs, whole file or parts.
    let ids = match (result.get("id"), result.get("parts")) {
        (Some(id), _) if id.is_u64() => Some(vec![id.clone()]),
        (_, Some(serde_json::Value::Array(parts))) => Some(parts.clone()),
        _ => None,
    };
    if let Some(ids) = ids {
        result["ids"] = ids.into();
    }
}

/// How many levels below the root folder `id` is (the root is 0).
fn folder_level(id: u64, folders: &[crate::api::FolderEntry]) -> usize {
    let parent: HashMap<u64, u64> = folders.iter().map(|f| (f.id, f.parentid)).collect();
    let (mut level, mut current) = (0, id);
    while let Some(&p) = parent.get(&current) {
        if p == 0 || p == current || level > 1000 {
            break;
        }
        level += 1;
        current = p;
    }
    level
}

/// Leave out of `entries` (as `walk_dir` collects them under `root`) what
/// O2 Cloud won't take, given that `root` becomes a folder at `root_level`:
/// folders deeper than `MAX_FOLDER_LEVEL` or with too long a name, with
/// everything in them, and files with too long a name. Returns each one
/// left out with the reason: the folders once, and every file.
fn keep_within_o2_limits(
    entries: &mut Vec<(PathBuf, bool)>,
    root: &Path,
    root_level: usize,
) -> Vec<(PathBuf, bool, String)> {
    let mut bad_dirs: Vec<(PathBuf, String)> = Vec::new();
    let mut rejected = Vec::new();
    let mut dirs: Vec<&PathBuf> = entries.iter().filter(|(_, d)| *d).map(|(p, _)| p).collect();
    dirs.sort_by_key(|p| p.components().count()); // parents first
    for dir in dirs {
        if dir.as_path() == root || bad_dirs.iter().any(|(b, _)| dir.starts_with(b)) {
            continue;
        }
        let rel = dir.strip_prefix(root).unwrap_or(dir).components().count();
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let reason = crate::api::folder_name_problem(&name).or_else(|| {
            (root_level + rel > crate::api::MAX_FOLDER_LEVEL).then(|| {
                format!(
                    "O2 Cloud allows at most {} levels of folders below the root",
                    crate::api::MAX_FOLDER_LEVEL
                )
            })
        });
        if let Some(reason) = reason {
            rejected.push((dir.clone(), true, reason.clone()));
            bad_dirs.push((dir.clone(), reason));
        }
    }
    entries.retain(|(path, is_dir)| {
        if let Some((dir, reason)) = bad_dirs.iter().find(|(b, _)| path.starts_with(b)) {
            if !is_dir {
                let reason = format!("in {}: {}", local_path_in(root, dir), reason);
                rejected.push((path.clone(), false, reason));
            }
            return false;
        }
        if !is_dir {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(reason) = crate::api::file_name_problem(&name) {
                rejected.push((path.clone(), false, reason));
                return false;
            }
        }
        true
    });
    rejected
}

/// `file_path` inside the uploaded directory `local_dir`, with `/` on
/// every platform.
fn local_path_in(local_dir: &Path, file_path: &Path) -> String {
    file_path
        .strip_prefix(local_dir)
        .unwrap_or(file_path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Return the ID of the folder `name` inside `parent`, creating it if it
/// doesn't exist yet.
async fn ensure_folder(
    client: &O2Client,
    auth: &AuthConfig,
    existing_folders: &[crate::api::FolderEntry],
    name: &str,
    parent: u64,
    exact: bool,
) -> Result<u64, O2Error> {
    // As O2 Cloud stores it: a local `viaje 📷` is the cloud's `viaje `,
    // and a decomposed `é` its composed one (#84).
    if let Some(f) = find_folder_entry(existing_folders, name, parent, exact) {
        crate::detail!("  📁 {}/ (exists id:{})", name, f.id);
        return Ok(f.id);
    }
    // New: composed, as the website and phones name it, unless a local
    // sibling differs from it only so.
    let made = if exact {
        std::borrow::Cow::Borrowed(name)
    } else {
        crate::util::composed(name)
    };
    let id = client.create_folder(&made, parent, auth).await?;
    crate::detail!("  📁 {}/ (created id:{})", name, id);
    Ok(id)
}

/// How a directory entry should be treated when walking a local tree.
enum EntryKind {
    Dir,
    File,
    /// A symlink pointing at a directory. Never followed: a link back to
    /// an ancestor would otherwise recurse forever.
    SymlinkedDir,
    /// A symlink pointing at nothing (its target is gone, as in a Python
    /// venv whose interpreter was removed): nothing to read, so skipped
    /// with a warning rather than failing the whole run (#61).
    BrokenLink,
}

fn entry_kind(entry: &std::fs::DirEntry) -> EntryKind {
    // `DirEntry::file_type` does not follow symlinks, unlike `Path::is_dir`.
    match entry.file_type() {
        Ok(t) if t.is_dir() => EntryKind::Dir,
        Ok(t) if t.is_symlink() && entry.path().is_dir() => EntryKind::SymlinkedDir,
        // `metadata` follows the link: it fails when there's nothing there.
        Ok(t) if t.is_symlink() && std::fs::metadata(entry.path()).is_err() => {
            EntryKind::BrokenLink
        }
        _ => EntryKind::File,
    }
}

/// Files and folders the OS creates for its own use, which shouldn't
/// clutter the cloud. Compared in lowercase.
const SYSTEM_NAMES: &[&str] = &[
    "thumbs.db",
    "ehthumbs.db",
    "desktop.ini",
    "$recycle.bin",
    "system volume information",
    "icon\r", // macOS custom folder icon
];

/// Whether a walk skips the entry `name`: hidden entries (starting with
/// `.`: O2 Cloud rejects dotfiles, and dotdirs like `.git` should never
/// be uploaded) and the OS files in `SYSTEM_NAMES`.
fn is_skipped_name(name: &str) -> bool {
    name.starts_with('.') || SYSTEM_NAMES.contains(&name.to_lowercase().as_str())
}

/// The extensions given to `--ext`, lowercase and without the leading
/// `*` or dot (`*.JPG` → `jpg`), leaving out empty ones.
pub fn normalize_extensions(extensions: &[String]) -> Vec<String> {
    extensions
        .iter()
        .map(|e| {
            e.trim()
                .trim_start_matches('*')
                .trim_start_matches('.')
                .to_lowercase()
        })
        .filter(|e| !e.is_empty())
        .collect()
}

/// Keep, of the `entries` `walk_dir` collected under `root`, the files
/// with one of the `wanted` extensions (see `normalize_extensions`), the
/// directories that hold one somewhere below, and `root` itself.
fn keep_extensions(entries: &mut Vec<(PathBuf, bool)>, root: &Path, wanted: &[String]) {
    // By the end of the name, so `tar.gz` works too.
    let is_wanted = |p: &Path| {
        p.file_name().is_some_and(|n| {
            let name = n.to_string_lossy().to_lowercase();
            wanted.iter().any(|e| {
                name.len() > e.len() + 1
                    && name.ends_with(e.as_str())
                    && name[..name.len() - e.len()].ends_with('.')
            })
        })
    };
    entries.retain(|(p, is_dir)| *is_dir || is_wanted(p));
    let mut needed: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for (path, _) in entries.iter().filter(|(_, is_dir)| !is_dir) {
        for dir in path.ancestors().skip(1) {
            if !needed.insert(dir.to_path_buf()) || dir == root {
                break;
            }
        }
    }
    entries.retain(|(p, is_dir)| !is_dir || p == root || needed.contains(p));
}

/// Recursively collect files and directories under `dir`, skipping the
/// entries `is_skipped_name` rejects.
/// Symlinked files are followed; symlinked directories are skipped.
fn walk_dir(
    dir: &Path,
    entries: &mut Vec<(PathBuf, bool)>,
    skipped: &mut u32,
) -> Result<(), O2Error> {
    entries.push((dir.to_path_buf(), true));
    for entry in std::fs::read_dir(dir).map_err(|e| {
        O2Error::Io(std::io::Error::new(
            e.kind(),
            format!("Cannot read dir {}: {}", dir.display(), e),
        ))
    })? {
        let entry = entry.map_err(|e| {
            O2Error::Io(std::io::Error::new(
                e.kind(),
                format!("Read error in {}: {}", dir.display(), e),
            ))
        })?;
        let path = entry.path();
        let skip = path
            .file_name()
            .is_some_and(|n| is_skipped_name(&n.to_string_lossy()));
        if skip {
            *skipped += 1;
            continue;
        }
        match entry_kind(&entry) {
            EntryKind::Dir => walk_dir(&path, entries, skipped)?,
            EntryKind::File => entries.push((path, false)),
            EntryKind::SymlinkedDir => {
                crate::warn!("  ⚠ Skipping symlinked directory {}", path.display())
            }
            EntryKind::BrokenLink => crate::warn!(
                "  ⚠ Skipping {}: a link to something that no longer exists",
                path.display()
            ),
        }
    }
    Ok(())
}

fn dir_size(dir: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let skip = path
                .file_name()
                .is_some_and(|n| is_skipped_name(&n.to_string_lossy()));
            if skip {
                continue;
            }
            match entry_kind(&entry) {
                EntryKind::Dir => total += dir_size(&path),
                EntryKind::File => {
                    if let Ok(meta) = std::fs::metadata(&path) {
                        total += meta.len();
                    }
                }
                EntryKind::SymlinkedDir | EntryKind::BrokenLink => {}
            }
        }
    }
    total
}

// ------------------------------------------------------------------
// Zip & Upload
// ------------------------------------------------------------------

/// Run synchronous filesystem work on tokio's blocking thread pool.
async fn spawn_blocking_io<T, F>(f: F) -> Result<T, O2Error>
where
    F: FnOnce() -> Result<T, O2Error> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(|e| {
        O2Error::Io(std::io::Error::other(format!(
            "Background task failed: {}",
            e
        )))
    })?
}

/// Upload `files` to `folder_id` one after another (`upload`, and the zip
/// of `upload-zip`), going on past a failure. With `--json` the result is
/// one entry for one file, a list for more; with `--json-lines`, events.
/// Ends with the first conflict or failure's error if there were any:
/// a failure as `Partial` when some files went up.
pub async fn upload_files(
    client: &O2Client,
    auth: &AuthConfig,
    files: &[PathBuf],
    folder_id: Option<u64>,
    opts: &UploadOptions,
    json: bool,
    command: &str,
) -> Result<(), O2Error> {
    let bytes: u64 = files
        .iter()
        .filter_map(|f| std::fs::metadata(f).ok())
        .map(|m| m.len())
        .sum();
    crate::events::emit(
        "start",
        serde_json::json!({
            "command": command, "files": files.len(), "bytes": bytes,
            "schema": crate::events::SCHEMA, "run": crate::log::run_id(),
        }),
    );
    let mut entries = Vec::new();
    let (mut failed, mut conflicts, mut first_error) = (0usize, 0usize, None);
    let single = files.len() == 1;
    // Uploads of the last minutes may not be in a folder's listing yet:
    // then the account's (from the cache), once they show up, so a file
    // sent a moment ago isn't sent again as `name (1)`. Once for all.
    // Two files with the same name in one command: the second must see the
    // first, which the folder's listing won't show yet.
    // By `match_key`: an `é` composed and one decomposed are one name to
    // the cloud now (#84).
    let names: Vec<String> = files
        .iter()
        .filter_map(|f| {
            f.file_name()
                .map(|n| crate::util::match_key(&n.to_string_lossy()))
        })
        .collect();
    let repeated = names
        .iter()
        .enumerate()
        .any(|(i, n)| names[..i].contains(n));
    let largest = files
        .iter()
        .filter_map(|f| std::fs::metadata(f).ok())
        .map(|m| m.len())
        .max()
        .unwrap_or(0);
    let mut listing = if !needs_listing(opts, largest) {
        None
    } else if crate::cache::pending_count(&auth.msisdn) > 0 {
        let (all, unsettled) = client.get_all_media_settled(auth, SETTLE_WAIT).await?;
        if unsettled > 0 {
            crate::warn!(
                "⚠ {} file(s) uploaded moments ago still aren't listed; if any of them is \
                 one of these, it may be uploaded again as `name (1)`",
                unsettled
            );
        }
        Some(all)
    } else if repeated || !crate::cache::provisional_ids(&auth.msisdn).is_empty() {
        // Files uploaded moments ago aren't in the folder's own listing
        // yet, only in the full one (as uploaded): checked against it, a
        // second upload of one is a conflict, not a twin.
        Some(client.get_all_media(auth).await?)
    } else {
        None
    };
    for (n, file) in files.iter().enumerate() {
        let before = entries.len();
        match upload_file(
            client,
            auth,
            file,
            folder_id,
            opts,
            &mut entries,
            listing.as_deref(),
        )
        .await
        {
            Ok(()) => {
                // What went up, for the next files of this command.
                if let (Some(listing), Some(entry)) = (listing.as_mut(), entries.last()) {
                    let local_ms = std::fs::metadata(file)
                        .and_then(|m| m.modified())
                        .ok()
                        .map(mtime_ms);
                    let item = serde_json::json!({
                        "id": entry["id"], "name": entry["name"], "folder": entry["folderid"],
                        "size": entry["size"], "modificationdate": local_ms,
                    });
                    if let Ok(item) = serde_json::from_value::<crate::api::MediaItem>(item) {
                        listing.push(item);
                    }
                }
            }
            Err(O2Error::SessionExpired) => {
                // This one and the rest weren't uploaded.
                if !single {
                    for rest in &files[n..] {
                        let entry = failed_entry(rest, "not uploaded: the session expired");
                        crate::events::emit("file", entry.clone());
                        entries.push(entry);
                    }
                }
                first_error = Some(O2Error::SessionExpired);
                break;
            }
            Err(e) => {
                let message = crate::redact::text(&e.to_string());
                if matches!(e, O2Error::Conflict(_)) {
                    conflicts += 1;
                } else {
                    failed += 1;
                    if !single {
                        crate::warn!("  ⚠ {}: {}", file.display(), message);
                    }
                }
                // A conflict has its entry already; a failure of one of
                // several gets one. A single file's failure is the error
                // itself (`{"error": …}` with --json).
                if entries.len() == before && !single {
                    let entry = failed_entry(file, &message);
                    crate::events::emit("file", entry.clone());
                    entries.push(entry);
                }
                crate::log::warn(
                    "upload",
                    "file failed",
                    serde_json::json!({ "local": file.display().to_string(), "error": message }),
                );
                first_error.get_or_insert(e);
            }
        }
    }
    if json && !crate::events::on() {
        match (single, entries.first()) {
            (true, Some(one)) => print_json(one),
            (true, None) => {}
            (false, _) => print_json(&serde_json::Value::Array(entries.clone())),
        }
    }
    let count = |action: &str| entries.iter().filter(|e| e["action"] == action).count();
    crate::events::emit(
        "summary",
        serde_json::json!({
            "files": files.len(), "uploaded": count("uploaded"), "updated": count("updated"),
            "skipped": count("skipped"), "differs": count("differs"),
            "conflicts": conflicts, "failed": failed,
        }),
    );
    match first_error {
        None => Ok(()),
        Some(e) if single || matches!(e, O2Error::SessionExpired) => Err(e),
        Some(e) if failed == files.len() => Err(e),
        Some(_) if failed > 0 => Err(O2Error::Partial(format!(
            "{} of {} files failed to upload",
            failed,
            files.len()
        ))),
        Some(_) => Err(O2Error::Conflict(format!(
            "{} file(s) have another size than in the cloud and weren't uploaded",
            conflicts
        ))),
    }
}

/// The `--json` entry of a file that wasn't uploaded, with why.
fn failed_entry(file: &Path, error: &str) -> serde_json::Value {
    serde_json::json!({
        "local": file.display().to_string(),
        "name": file.file_name().map(|n| n.to_string_lossy().into_owned()),
        "action": "failed",
        "error": error,
    })
}

// ------------------------------------------------------------------
// Download
// ------------------------------------------------------------------

/// Reduce a server-supplied media name to a bare file name that is safe to
/// create in the current directory: any directory components (`../`,
/// absolute paths, either slash style) are stripped, and the rest made
/// safe as `download-dir` does (`local_name`: control characters, and on
/// Windows `<>:"|?*`, trailing dots and spaces, and device names such as
/// `CON`, which would otherwise write into a stream of another file, onto
/// another drive or into a device). Returns `None` if nothing usable
/// remains.
fn safe_local_file_name(name: &str, windows: bool) -> Option<String> {
    let last = name.rsplit(['/', '\\']).next()?;
    if matches!(last, "" | "." | "..") {
        return None;
    }
    let safe = download_dir::local_name(last, 0, false, windows);
    // `local_name` falls back to `<id>.bin` when nothing is left.
    (safe != "0.bin" || last == "0.bin").then_some(safe)
}

/// Download a file from O2 Cloud. `target` is a media ID, a file path
/// (`/docs/a.txt`) or a file name if it is unique, as for `rm`.
///
/// If `output` is `None`, the file is saved under its real name in the
/// current directory (falling back to `{id}.bin` if the name is empty or
/// unsafe).
/// Refuses to overwrite an existing local file.
pub async fn download_file(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    output: Option<PathBuf>,
    json: bool,
) -> Result<(), O2Error> {
    // Fetch the signed download URL (and real name) from the media listing
    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, .. } =
        media_for_target(client, auth, target, &folders, Needs::File).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    let by_id = target
        .parse::<u64>()
        .ok()
        .and_then(|id| media.iter().find(|m| m.id == id));
    // The file's name and the media items that hold it: one, or the
    // parts of a file uploaded in parts.
    let (name, pieces) = match by_id {
        Some(item) => (item.name.clone(), vec![item]),
        // Not a known ID: resolve as a file path or unique file name.
        None => match find_file(target, &folders, &folder_name, &media) {
            Ok(item) => (item.name.clone(), vec![item]),
            // No such file, but maybe it went up in parts.
            Err(O2Error::NotFound(msg)) => {
                let first = match find_file(&part_name(target, 1), &folders, &folder_name, &media) {
                    Ok(first) => first,
                    Err(O2Error::NotFound(_)) => return Err(O2Error::NotFound(msg)),
                    // Part 1 there twice (a run cut short sent it again):
                    // by its path, the copies are in one folder; the set
                    // is checked below.
                    Err(e @ O2Error::Ambiguous(_)) => {
                        match first_part_copies(target, &folders, &folder_name, &media) {
                            Some(first) => first,
                            None => return Err(e),
                        }
                    }
                    Err(e) => return Err(e),
                };
                let base = target.rsplit('/').next().unwrap_or(target);
                (
                    Some(base.to_string()),
                    file_parts_to_read(first, base, &media)?,
                )
            }
            Err(e) => return Err(e),
        },
    };
    let ids: Vec<u64> = pieces.iter().map(|m| m.id).collect();

    let output_path = match output {
        Some(p) => p,
        None => match name
            .as_deref()
            .and_then(|n| safe_local_file_name(n, cfg!(windows)))
        {
            Some(name) => PathBuf::from(name),
            None => PathBuf::from(format!("{}.bin", ids[0])),
        },
    };

    // The file is written in place (an app may follow its size as the
    // progress), with a hidden marker next to it saying which download
    // it is until it's complete: a cut download is resumed by running
    // the same command again, and anything else there is never touched.
    let size = pieces.iter().map(|m| m.size).sum::<Option<u64>>();
    let marker = download_marker(&output_path);
    let mark = serde_json::json!({ "ids": ids, "size": size }).to_string();
    let resuming = if output_path.exists() {
        match std::fs::read_to_string(&marker) {
            Ok(found) if found == mark => true,
            _ => {
                return Err(O2Error::Conflict(format!(
                    "Refusing to overwrite existing file: {}",
                    output_path.display()
                )))
            }
        }
    } else {
        false
    };
    crate::config::write_private(&marker, mark.as_bytes()).map_err(|e| {
        O2Error::Io(std::io::Error::new(
            e.kind(),
            format!("{}: {}", marker.display(), e),
        ))
    })?;
    let mut file = if resuming {
        tokio::fs::File::from_std(download_dir::open_part(&output_path)?)
    } else {
        crate::api::create_new_file(&output_path).await?
    };
    let have = file.metadata().await?.len();
    crate::events::emit(
        "start",
        serde_json::json!({
            "command": "download", "files": 1, "bytes": size,
            "schema": crate::events::SCHEMA, "run": crate::log::run_id(),
        }),
    );
    let bar = crate::ui::start("Downloading", 1, size.unwrap_or(0).saturating_sub(have));
    match (resuming, pieces.len()) {
        (true, _) => crate::info!(
            "→ Resuming {} from {}...",
            output_path.display(),
            format_size(have)
        ),
        (false, 1) => crate::info!("→ Downloading media {}...", ids[0]),
        (false, n) => crate::info!("→ Downloading {} parts ({})...", n, ids[0]),
    }
    // The listing's URL for a single file; parts get a fresh one each,
    // as they may expire during a long join.
    let urls: HashMap<u64, String> = match pieces.as_slice() {
        [item] => item
            .url
            .clone()
            .map(|url| (item.id, url))
            .into_iter()
            .collect(),
        _ => HashMap::new(),
    };
    let key = serde_json::json!({ "name": name });
    let bytes_written = crate::events::track(
        key,
        size.unwrap_or(0),
        download_dir::fetch_pieces(client, auth, &pieces, size, &mut file, &output_path, &urls),
    )
    .await
    .inspect_err(|_| {
        crate::warn!(
            "  (the part downloaded stays in {}: run the same command again to resume)",
            output_path.display()
        );
    })?;
    drop(bar);
    let mtime = pieces[0].modificationdate.or(pieces[0].creationdate);
    download_dir::finish(file, mtime, &output_path).await?;
    let _ = std::fs::remove_file(&marker);

    crate::info!(
        "✓ Downloaded {} to {}",
        format_size(bytes_written),
        output_path.display()
    );
    if json || crate::events::on() {
        let path = plain_path(output_path.canonicalize().unwrap_or(output_path));
        let mut out = serde_json::json!({
            "name": name,
            "path": path.display().to_string(),
            "size": bytes_written,
            "ids": ids,
        });
        if ids.len() > 1 {
            out["parts"] = ids.into();
        } else {
            out["id"] = ids[0].into();
        }
        out["action"] = "downloaded".into();
        if crate::events::on() {
            crate::events::emit("file", out);
            crate::events::emit("summary", serde_json::json!({ "files": 1 }));
        } else {
            print_json(&out);
        }
    }
    Ok(())
}

/// `path` without Windows' `\\?\` prefix, which `canonicalize` adds and
/// which people and most programs don't expect.
fn plain_path(path: PathBuf) -> PathBuf {
    let text = path.display().to_string();
    match (text.strip_prefix(r"\\?\UNC\"), text.strip_prefix(r"\\?\")) {
        (Some(unc), _) => PathBuf::from(format!(r"\\{}", unc)),
        (None, Some(local)) => PathBuf::from(local),
        _ => path,
    }
}

/// The hidden file that marks `path` as a download in progress:
/// `.<name>.o2dl` next to it.
fn download_marker(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{}.o2dl", name))
}

/// The parts of the file `base` uploaded in parts, in order, starting
/// with its first part `first`: every `base.NNN` in the same folder.
/// Fails unless they make a complete file: no part missing between the
/// first and the last, every part but the last the same size, and the
/// last one smaller (`upload_pieces` makes sure of that, so a full-size
/// last part means later ones are missing). Parts can be missing because
/// an upload was cut short, or because the listing lags behind it.
fn file_parts<'a>(
    first: &'a crate::api::MediaItem,
    base: &str,
    media: impl IntoIterator<Item = &'a crate::api::MediaItem>,
) -> Result<Vec<&'a crate::api::MediaItem>, O2Error> {
    parts_of_file(first, base, media, false)
}

/// `file_parts`, for reading the file: a part that is in the folder more
/// than once as copies of the same size and date (a run cut between
/// sending it and O2 Cloud listing it sent it again) is taken once, the
/// oldest copy (#69).
fn file_parts_to_read<'a>(
    first: &'a crate::api::MediaItem,
    base: &str,
    media: impl IntoIterator<Item = &'a crate::api::MediaItem>,
) -> Result<Vec<&'a crate::api::MediaItem>, O2Error> {
    parts_of_file(first, base, media, true)
}

fn parts_of_file<'a>(
    first: &'a crate::api::MediaItem,
    base: &str,
    media: impl IntoIterator<Item = &'a crate::api::MediaItem>,
    copies_ok: bool,
) -> Result<Vec<&'a crate::api::MediaItem>, O2Error> {
    let mut by_number: HashMap<usize, Vec<&crate::api::MediaItem>> = HashMap::new();
    for m in media.into_iter().filter(|m| m.folderid == first.folderid) {
        if let Some(n) = m.name.as_deref().and_then(|n| part_number(base, n)) {
            by_number.entry(n).or_default().push(m);
        }
    }
    let incomplete = |why: String| {
        O2Error::NotFound(format!(
            "a complete set of parts of {}: {}. If they were uploaded a moment \
             ago, try again in a minute; otherwise download the parts by ID",
            base, why
        ))
    };
    let last = by_number.keys().copied().max().unwrap_or(1);
    let parts = (1..=last)
        .map(|n| match by_number.get(&n).map(Vec::as_slice) {
            Some([part]) => Ok(*part),
            Some(found)
                if copies_ok
                    && found.iter().all(|m| {
                        (m.size, m.modificationdate) == (found[0].size, found[0].modificationdate)
                    }) =>
            {
                Ok(*found.iter().min_by_key(|m| m.id).expect("not empty"))
            }
            Some(found) => Err(O2Error::Ambiguous(format!(
                "{} files are named '{}' in that folder (IDs {}); move all but one to the \
                 trash (`o2cloud rm <id>`), or download the parts by ID",
                found.len(),
                part_name(base, n),
                found
                    .iter()
                    .map(|m| m.id.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
            None => Err(incomplete(format!("{} is missing", part_name(base, n)))),
        })
        .collect::<Result<Vec<_>, _>>()?;

    let full = parts[0].size;
    if let Some(odd) = parts[..parts.len() - 1].iter().find(|p| p.size != full) {
        return Err(incomplete(format!(
            "{} isn't the same size as the other parts",
            odd.name.as_deref().unwrap_or("?")
        )));
    }
    let last_part = parts[parts.len() - 1];
    let last_is_smaller = matches!((full, last_part.size), (Some(f), Some(l)) if l < f);
    if !last_is_smaller {
        return Err(incomplete(format!(
            "the parts after {} are missing",
            last_part.name.as_deref().unwrap_or("?")
        )));
    }
    Ok(parts)
}

/// The oldest copy of part 1 of the file `target` (a path, or a bare name
/// searched in the whole account), when it is there more than once in
/// one folder as copies of the same size and date: copies of one part. A
/// name in several folders, or copies that differ, stay ambiguous.
fn first_part_copies<'a>(
    target: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    media: &'a [crate::api::MediaItem],
) -> Option<&'a crate::api::MediaItem> {
    let (folder, base) = match target.rsplit_once('/') {
        Some((dir, base)) => {
            let dir = if dir.is_empty() { "/" } else { dir };
            let folder = resolve_target(Some(dir.to_string()), folders, folder_name).ok()?;
            (Some(folder), base)
        }
        None => (None, target),
    };
    let first = part_name(base, 1);
    let copies: Vec<&crate::api::MediaItem> = media
        .iter()
        .filter(|m| m.name.as_deref() == Some(first.as_str()))
        .filter(|m| folder.is_none_or(|f| m.folderid == Some(f)))
        .collect();
    let one = copies.first()?;
    copies
        .iter()
        .all(|m| {
            (m.folderid, m.size, m.modificationdate)
                == (one.folderid, one.size, one.modificationdate)
        })
        .then(|| copies.iter().min_by_key(|m| m.id).copied())
        .flatten()
}

/// How much smaller than the part size a part can be: `upload_pieces`
/// shrinks it a byte at a time while the size is a multiple of it.
const PART_SHRINK_MAX: u64 = 64;

/// The part size given in `O2CLOUD_PART_SIZE`, for tests: with it, files
/// go up in parts of that size, and parts of that size are taken for the
/// CLI's (see `made_by_cli`).
pub fn test_part_size() -> Option<u64> {
    std::env::var("O2CLOUD_PART_SIZE").ok()?.parse().ok()
}

/// Whether a complete set of parts (see `file_parts`) was made by this
/// CLI (or an app using it) rather than being someone's own `x.001`,
/// `x.002`… volumes, uploaded as files of their own: every part but the
/// last is the CLI's part size, which has always been `DEFAULT_PART_SIZE`
/// (at most a few bytes less: see `upload_pieces`).
pub(crate) fn made_by_cli(parts: &[&crate::api::MediaItem]) -> bool {
    let Some(full) = parts.first().and_then(|p| p.size) else {
        return false;
    };
    parts.len() > 1
        && std::iter::once(DEFAULT_PART_SIZE)
            .chain(test_part_size())
            .any(|size| full <= size && full + PART_SHRINK_MAX >= size)
}

// ------------------------------------------------------------------
// Find
// ------------------------------------------------------------------

/// Search files and folders by name (case-insensitive substring).
pub async fn find(
    client: &O2Client,
    auth: &AuthConfig,
    query: &str,
    json: bool,
) -> Result<(), O2Error> {
    let folders = client.get_all_folders(auth).await?;
    let media = client.get_all_media(auth).await?;

    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let q = query.to_lowercase();
    let mut found = 0u32;
    let mut folders_json = Vec::new();
    let mut files_json = Vec::new();

    // Folders
    for f in &folders {
        if f.name.to_lowercase().contains(&q) {
            let path = resolve_path(f.id, &folder_name, &folders);
            if json {
                folders_json.push(serde_json::json!({ "id": f.id, "name": f.name, "path": path }));
            } else {
                println!("📁 {:<12}  {}/", f.id, path);
            }
            found += 1;
        }
    }

    // Files (each folder's path worked out once, not once per file)
    let tree = Tree::new(&folders, &folder_name, &[]);
    for item in &media {
        let name = item.name.as_deref().unwrap_or("");
        if name.to_lowercase().contains(&q) {
            let folder_path = item
                .folderid
                .map(|fid| tree.path(fid))
                .unwrap_or_else(|| "/".into());
            let full = if folder_path == "/" {
                format!("/{}", name)
            } else {
                format!("{}/{}", folder_path, name)
            };
            if json {
                files_json.push(file_json(item, Some(full)));
            } else {
                let size = item.size.map(format_size).unwrap_or_else(|| "-".into());
                println!("📄 {:<12} {:>8}  {}", item.id, size, full);
            }
            found += 1;
        }
    }

    if json {
        print_json(&serde_json::json!({ "folders": folders_json, "files": files_json }));
    } else if found == 0 {
        println!("No results for '{}'", query);
    } else {
        println!("──\n{} results for '{}'", found, query);
    }

    Ok(())
}

// ------------------------------------------------------------------
// Delete
// ------------------------------------------------------------------

/// Delete a file or folder.  `target` can be a numeric ID, a folder path,
/// a file path (e.g. `/docs/a.txt`), or a bare file name if it is unique.
/// With `--recursive`, deletes a folder and all its contents; unless
/// `assume_yes` is set, this prompts for confirmation first.
pub async fn delete_target(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    recursive: bool,
    assume_yes: bool,
    folders: &[crate::api::FolderEntry],
) -> Result<(), O2Error> {
    let Lookup { media, .. } =
        media_for_target(client, auth, target, folders, Needs::ItemAndFolderContents).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    match resolve_item(target, folders, &folder_name, &media)? {
        Item::Folder(id) => {
            delete_folder_checked(
                client,
                auth,
                id,
                folders,
                &folder_name,
                &media,
                recursive,
                assume_yes,
            )
            .await
        }
        Item::File(item) => delete_file(client, auth, item).await,
        Item::Parts(name, parts) => {
            let ids: Vec<u64> = parts.iter().map(|p| p.id).collect();
            crate::info!("→ Deleting {} ({} parts)...", name, ids.len());
            delete_files_batched(client, auth, &ids).await?;
            crate::info!("✓ Deleted {} ({} parts)", name, ids.len());
            Ok(())
        }
    }
}

/// A file or folder named on the command line.
enum Item<'a> {
    Folder(u64),
    File(&'a crate::api::MediaItem),
    /// A file uploaded in parts, named by its own name (`big.iso` for
    /// `big.iso.001`…): the name and its parts in order.
    Parts(String, Vec<&'a crate::api::MediaItem>),
}

/// Refuse a part of a file the CLI uploaded in parts named on its own
/// (by name or path, not by ID): acting on it alone breaks the file.
fn refuse_lone_part(
    item: &crate::api::MediaItem,
    media: &[crate::api::MediaItem],
) -> Result<(), O2Error> {
    let Some((base, n)) = item.name.as_deref().and_then(split_part_name) else {
        return Ok(());
    };
    let siblings = || media.iter().filter(|m| m.folderid == item.folderid);
    // A file of its own named `base` makes `base.NNN` plain files.
    if siblings().any(|m| m.name.as_deref() == Some(base)) {
        return Ok(());
    }
    let first_name = part_name(base, 1);
    let Some(first) = siblings().find(|m| m.name.as_deref() == Some(first_name.as_str())) else {
        return Ok(());
    };
    match file_parts(first, base, siblings()) {
        Ok(parts) if made_by_cli(&parts) && parts.iter().any(|p| p.id == item.id) => {
            Err(O2Error::Invalid(format!(
                "{} is part {} of {} of {}, which was uploaded in parts: on its own \
                 it would break {}. Name `{}` to act on the whole file, or use this \
                 part's ID ({}) for this part only",
                item.name.as_deref().unwrap_or("?"),
                n,
                parts.len(),
                base,
                base,
                base,
                item.id
            )))
        }
        _ => Ok(()),
    }
}

/// Apply a change to each part in turn: `change` gives the part's name
/// then and the change. If one fails, the ones done are put back as
/// `undo` says (as far as possible), so the file isn't left split.
async fn update_parts(
    client: &O2Client,
    auth: &AuthConfig,
    parts: &[&crate::api::MediaItem],
    change: impl Fn(&crate::api::MediaItem) -> (String, serde_json::Value),
    undo: impl Fn(&crate::api::MediaItem) -> (String, serde_json::Value),
) -> Result<(), O2Error> {
    for (i, part) in parts.iter().enumerate() {
        let (name, changes) = change(part);
        if let Err(e) = client.update_file(part.id, &name, changes, auth).await {
            for done in &parts[..i] {
                let (name, changes) = undo(done);
                let _ = client.update_file(done.id, &name, changes, auth).await;
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Whether `files` has a file named `name`, or a part of one (`name.NNN`),
/// other than the files `own`.
fn name_taken(files: &[crate::api::MediaItem], name: &str, own: &[u64]) -> bool {
    files.iter().any(|m| {
        !own.contains(&m.id)
            && m.name
                .as_deref()
                .is_some_and(|n| n == name || part_number(name, n).is_some())
    })
}

/// What a command can be given, which decides how much of the account
/// `media_for_target` lists.
#[derive(Clone, Copy, PartialEq)]
enum Needs {
    /// Only a file (`download`); a folder ID or path is looked up as a
    /// file name.
    File,
    /// A file, or a folder whose files the command doesn't use.
    Item,
    /// A file, or a folder whose files it does use (`rm` shows and
    /// deletes them).
    ItemAndFolderContents,
}

/// The files `media_for_target` found: the whole account, or with
/// `complete` false only the target (or nothing, for a folder ID).
struct Lookup {
    media: Vec<crate::api::MediaItem>,
    complete: bool,
}

/// How long `media_for_target` waits for a new upload to show up, and
/// how long it waits between asking: from the first delay, each 1.5
/// times the last, up to the longest (about 11 requests in 60 s).
const NEW_UPLOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
const NEW_UPLOAD_FIRST_POLL: std::time::Duration = std::time::Duration::from_secs(1);
const NEW_UPLOAD_LONGEST_POLL: std::time::Duration = std::time::Duration::from_secs(8);

/// How far back the change log is searched for a deletion of an unlisted
/// ID: from a day before the latest upload listed, but no more than 30
/// days back, to keep the answer small.
const DELETED_LOOKBACK_MS: u64 = 24 * 3600 * 1000;
const DELETED_MAX_LOOKBACK_MS: u64 = 30 * 24 * 3600 * 1000;

/// The files in `folder` (`None`: the photos and videos with no folder),
/// to check a name there: taken from `media` if it is `complete` (the
/// whole account), otherwise asked for.
async fn files_in(
    client: &O2Client,
    auth: &AuthConfig,
    folder: Option<u64>,
    media: &[crate::api::MediaItem],
    complete: bool,
) -> Result<Vec<crate::api::MediaItem>, O2Error> {
    let listed;
    let media = match (complete, folder) {
        (true, _) => media,
        (false, Some(id)) => return client.get_folder_media(id, auth).await,
        (false, None) => {
            listed = client.get_all_media(auth).await?;
            &listed
        }
    };
    Ok(media
        .iter()
        .filter(|m| m.folderid == folder)
        .cloned()
        .collect())
}

/// The files needed to resolve `target`. Listing every file takes seconds
/// on a large account, so this lists as little as `resolve_item` (or, for
/// `Needs::File`, `download_file`) needs to resolve `target` the same way:
/// - a folder ID or path: nothing, unless the command uses its files;
/// - a file ID: that one file, asked for by ID;
/// - a file path (`/docs/a.txt`): the files in its folder.
///
/// A bare name, which may be any file in the account, lists everything
/// (`listed_media`), as does anything the shortcuts don't find.
async fn media_for_target(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    folders: &[crate::api::FolderEntry],
    needs: Needs,
) -> Result<Lookup, O2Error> {
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    // In `resolve_item`'s order: folder ID, file ID, folder path or name.
    let numeric = target.parse::<u64>().ok();
    let folder_id = numeric.filter(|id| folder_name.contains_key(id));
    let by_id = match numeric {
        // Not found (or an error): left to the listing, which also
        // resolves numeric names and waits for new uploads.
        Some(id) if folder_id.is_none() => client.get_media_by_id(id, auth).await.ok().flatten(),
        _ => None,
    };
    let is_folder = needs != Needs::File
        && by_id.is_none()
        && (folder_id.is_some()
            || resolve_target(Some(target.to_string()), folders, &folder_name).is_ok());
    let shortcut = if let Some(item) = by_id {
        Some(vec![item])
    } else if is_folder {
        (needs == Needs::Item).then(Vec::new)
    } else if let Some((dir, name)) = target.rsplit_once('/') {
        let dir = if dir.is_empty() { "/" } else { dir };
        match resolve_target(Some(dir.to_string()), folders, &folder_name) {
            Ok(folder_id) => {
                let media = client.get_folder_media(folder_id, auth).await?;
                let has = |n: &str| media.iter().any(|m| m.name.as_deref() == Some(n));
                // The folder's listing shows a new upload only after
                // 10–60 s, and the parts of a split file one by one, while
                // `ls` already lists what this CLI uploaded (see
                // `cache::note_uploaded`): if the file isn't there as such
                // and uploads to this folder are still pending, the
                // account's listing (brought up to date first) has it.
                if has(name) {
                    Some(media)
                } else if crate::cache::provisional_in(&auth.msisdn, folder_id) {
                    None
                } else {
                    // Without a cache nothing is provisional, but what
                    // this CLI uploaded here in the last few minutes under
                    // that name (or as its parts) is known as sent. The
                    // server doesn't return it yet, even by ID, but its
                    // change log already tells which were deleted since.
                    let recent: Vec<(u64, crate::cache::CachedItem)> =
                        crate::cache::recent_in(&auth.msisdn, folder_id)
                            .into_iter()
                            .filter(|(_, r)| {
                                r.name
                                    .as_deref()
                                    .is_some_and(|n| n == name || part_number(name, n).is_some())
                                    && !media.iter().any(|m| m.id == r.id)
                            })
                            .collect();
                    let mut media = media;
                    if let Some(first) = recent.iter().map(|(at, _)| *at).min() {
                        // A margin for the difference between this clock
                        // and the server's.
                        let from = first.saturating_sub(300) * 1000;
                        let deleted: HashSet<u64> = client
                            .deleted_since(from, auth)
                            .await?
                            .into_iter()
                            .collect();
                        media.extend(
                            recent
                                .iter()
                                .filter(|(_, r)| !deleted.contains(&r.id))
                                .map(|(_, r)| crate::api::MediaItem::from_cached(r)),
                        );
                    }
                    Some(media)
                }
            }
            // No such folder: `find_file` says so without a listing.
            Err(_) => Some(Vec::new()),
        }
    } else {
        None
    };
    Ok(match shortcut {
        Some(media) => Lookup {
            media,
            complete: false,
        },
        None => Lookup {
            media: listed_media(client, auth, target, folders).await?,
            complete: true,
        },
    })
}

/// The account's files, for resolving `target`. The listing shows a new
/// upload only after 10–40 s, so a numeric `target` that is neither a
/// folder in `folders`, a listed file nor the name of one, but is newer
/// than every listed file (media IDs only grow), is asked for by ID until
/// it shows up: `rm`, `mv` & co. then work on the ID `upload` just printed.
async fn listed_media(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    folders: &[crate::api::FolderEntry],
) -> Result<Vec<crate::api::MediaItem>, O2Error> {
    let mut media = client.get_all_media(auth).await?;
    let Ok(id) = target.parse::<u64>() else {
        return Ok(media);
    };
    let known = folders.iter().any(|f| f.id == id) || media.iter().any(|m| m.id == id);
    let newest = media.iter().map(|m| m.id).max().unwrap_or(0);
    if known || id <= newest {
        return Ok(media);
    }
    // A folder or file *named* like the number (e.g. `2024`) wins, as in
    // `resolve_item`, without waiting.
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();
    let is_name = resolve_target(Some(target.to_string()), folders, &folder_name).is_ok()
        || !matches!(
            find_file(target, folders, &folder_name, &media),
            Err(O2Error::NotFound(_))
        );
    if is_name {
        return Ok(media);
    }
    // A file deleted since is in the change log: no use waiting for it.
    let now_ms = crate::config::now_unix() * 1000;
    let latest_upload = media.iter().filter_map(|m| m.date).max().unwrap_or(0);
    let from = latest_upload
        .saturating_sub(DELETED_LOOKBACK_MS)
        .max(now_ms.saturating_sub(DELETED_MAX_LOOKBACK_MS));
    if client
        .was_deleted_since(id, from, auth)
        .await
        .unwrap_or(false)
    {
        return Ok(media);
    }

    let start = std::time::Instant::now();
    let mut delay = NEW_UPLOAD_FIRST_POLL;
    loop {
        match client.get_media_by_id(id, auth).await {
            Ok(Some(item)) => {
                media.push(item);
                return Ok(media);
            }
            Ok(None) => {}
            // Leave it to the usual lookup to say it wasn't found.
            Err(_) => return Ok(media),
        }
        if start.elapsed() >= crate::testing::wait(NEW_UPLOAD_WAIT) {
            return Ok(media);
        }
        if delay == NEW_UPLOAD_FIRST_POLL {
            crate::info!(
                "  {} isn't listed yet; waiting up to {} s in case it was just uploaded...",
                id,
                NEW_UPLOAD_WAIT.as_secs()
            );
        }
        tokio::time::sleep(crate::testing::wait(delay)).await;
        delay = (delay * 3 / 2).min(NEW_UPLOAD_LONGEST_POLL);
    }
}

/// Resolve `target` to a folder or a file. Tried in order: a numeric
/// folder ID, a numeric file ID, a folder path/name, then a file path or
/// unique file name (see `find_file`).
fn resolve_item<'a>(
    target: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    media: &'a [crate::api::MediaItem],
) -> Result<Item<'a>, O2Error> {
    // Numeric ID: a folder or a file. If it matches neither, fall through
    // and treat it as a name (e.g. a folder called `2024`).
    if let Ok(id) = target.parse::<u64>() {
        if folder_name.contains_key(&id) {
            return Ok(Item::Folder(id));
        }
        if let Some(item) = media.iter().find(|m| m.id == id) {
            return Ok(Item::File(item));
        }
    }
    if let Ok(folder_id) = resolve_target(Some(target.to_string()), folders, folder_name) {
        return Ok(Item::Folder(folder_id));
    }
    match find_file(target, folders, folder_name, media) {
        Ok(item) => {
            refuse_lone_part(item, media)?;
            Ok(Item::File(item))
        }
        // No such file, but maybe it went up in parts.
        Err(O2Error::NotFound(msg)) => {
            let first = match find_file(&part_name(target, 1), folders, folder_name, media) {
                Ok(first) => first,
                Err(O2Error::NotFound(_)) => return Err(O2Error::NotFound(msg)),
                Err(e) => return Err(e),
            };
            let base = target.rsplit('/').next().unwrap_or(target);
            Ok(Item::Parts(
                base.to_string(),
                file_parts(first, base, media)?,
            ))
        }
        Err(e) => Err(e),
    }
}

/// Full cloud path of a file, e.g. `/docs/a.txt`.
fn file_path(
    item: &crate::api::MediaItem,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
) -> String {
    let dir = item
        .folderid
        .map(|fid| resolve_path(fid, folder_name, folders))
        .unwrap_or_else(|| "/".into());
    let name = item.name.as_deref().unwrap_or("?");
    if dir == "/" {
        format!("/{}", name)
    } else {
        format!("{}/{}", dir, name)
    }
}

/// Error for operations the web client does differently for folders and
/// that the CLI doesn't support yet.
fn folder_unsupported(what: &str) -> O2Error {
    O2Error::Invalid(format!("{} folders isn't supported yet (only files)", what))
}

// ------------------------------------------------------------------
// Share
// ------------------------------------------------------------------

/// Create a public link to a file or folder and print its URL (to stdout,
/// alone, so it can be captured by scripts).
pub async fn share(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    json: bool,
) -> Result<(), O2Error> {
    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, .. } =
        media_for_target(client, auth, target, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let (link, what, is_folder) = match resolve_item(target, &folders, &folder_name, &media)? {
        Item::Folder(id) => {
            if is_root_folder(id, &folders) {
                return Err(O2Error::Invalid(
                    "refusing to share the root folder (it would publish the whole account)".into(),
                ));
            }
            let path = resolve_path(id, &folder_name, &folders);
            (client.share_folder(id, auth).await?, path, true)
        }
        Item::File(item) => (
            client.share_files(&[item.id], auth).await?,
            file_path(item, &folders, &folder_name),
            false,
        ),
        Item::Parts(name, parts) => {
            let ids: Vec<u64> = parts.iter().map(|p| p.id).collect();
            let path = file_path(parts[0], &folders, &folder_name);
            let path = path.strip_suffix(".001").unwrap_or(&path).to_string();
            crate::info!(
                "  {} is in {} parts: the link has them all, to download and join \
                 (`cat {}.0* > {}`, or 7-Zip)",
                name,
                ids.len(),
                name,
                name
            );
            (client.share_files(&ids, auth).await?, path, false)
        }
    };

    crate::info!(
        "✓ Public link created for {}{} — anyone with it can access it:",
        what,
        if is_folder { "/" } else { "" }
    );
    if json {
        print_json(&serde_json::json!({
            "id": link.id,
            "url": link.url,
            "path": what,
            "folder": is_folder,
        }));
    } else {
        println!("{}", link.url);
    }
    if is_folder {
        crate::info!(
            "  (link {}; remove it with `o2cloud unshare {}`)",
            link.id,
            link.id
        );
    }
    Ok(())
}

/// List public folder links.
pub async fn list_shares(client: &O2Client, auth: &AuthConfig, json: bool) -> Result<(), O2Error> {
    let links = client.list_links(auth).await?;
    if links.is_empty() && json {
        print_json(&serde_json::json!([]));
        return Ok(());
    }
    if links.is_empty() {
        println!("No shared folders.");
        return Ok(());
    }
    let folders = client.get_all_folders(auth).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let folder_of = |link: &crate::api::PublicLink| match link.folderid {
        Some(fid) if folder_name.contains_key(&fid) => {
            Some(resolve_path(fid, &folder_name, &folders))
        }
        _ => None,
    };

    if json {
        let links_json: Vec<_> = links
            .iter()
            .map(|link| {
                serde_json::json!({
                    "id": link.id,
                    "url": link.url,
                    "uses": link.usages,
                    "folderid": link.folderid,
                    "path": folder_of(link),
                    "foldername": link.foldername,
                })
            })
            .collect();
        print_json(&serde_json::Value::Array(links_json));
        return Ok(());
    }

    // The folder goes last: its length varies, the URLs' doesn't.
    println!("{:<10} {:>5}  {:<88}  FOLDER", "LINK ID", "USES", "URL");
    for link in &links {
        let folder = match folder_of(link) {
            Some(path) => format!("{}/", path),
            None => link.foldername.clone().unwrap_or_else(|| "?".into()),
        };
        let uses = link
            .usages
            .map(|u| u.to_string())
            .unwrap_or_else(|| "-".into());
        println!("{:<10} {:>5}  {:<88}  {}", link.id, uses, link.url, folder);
    }
    Ok(())
}

/// Remove the public link(s) of a folder, or a link by its ID (as shown
/// by `o2cloud shares`).
pub async fn unshare(client: &O2Client, auth: &AuthConfig, target: &str) -> Result<(), O2Error> {
    let links = client.list_links(auth).await?;

    // A link ID from `o2cloud shares`.
    if let Ok(id) = target.parse::<u64>() {
        if links.iter().any(|l| l.id == id) {
            client.delete_links(&[id], auth).await?;
            crate::info!("✓ Removed public link {}", id);
            return Ok(());
        }
    }

    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, .. } =
        media_for_target(client, auth, target, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    match resolve_item(target, &folders, &folder_name, &media)? {
        Item::Folder(id) => {
            let path = format!("{}/", resolve_path(id, &folder_name, &folders));
            let ids: Vec<u64> = links
                .iter()
                .filter(|l| l.folderid == Some(id))
                .map(|l| l.id)
                .collect();
            if ids.is_empty() {
                return Err(O2Error::NotFound(format!("{} is not shared", path)));
            }
            client.delete_links(&ids, auth).await?;
            crate::info!("✓ {} is no longer shared", path);
            Ok(())
        }
        Item::File(_) | Item::Parts(..) => Err(O2Error::Invalid(
            "unsharing files isn't supported yet; remove the link from the O2 Cloud website".into(),
        )),
    }
}

// ------------------------------------------------------------------
// Move & rename
// ------------------------------------------------------------------

/// Move a file or folder into another folder.
pub async fn move_item(
    client: &O2Client,
    auth: &AuthConfig,
    source: &str,
    destination: &str,
) -> Result<(), O2Error> {
    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, complete } =
        media_for_target(client, auth, source, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let item = match resolve_item(source, &folders, &folder_name, &media)? {
        Item::File(item) => item,
        Item::Folder(id) => {
            return move_folder(client, auth, id, destination, &folders, &folder_name).await
        }
        Item::Parts(name, parts) => {
            let dest_id = resolve_target(Some(destination.to_string()), &folders, &folder_name)?;
            let dest_path = resolve_path(dest_id, &folder_name, &folders);
            if parts[0].folderid == Some(dest_id) {
                crate::info!("{} is already in {}", name, dest_path);
                return Ok(());
            }
            let ids: Vec<u64> = parts.iter().map(|p| p.id).collect();
            let there = files_in(client, auth, Some(dest_id), &media, complete).await?;
            if name_taken(&there, &name, &ids) {
                return Err(O2Error::Conflict(format!(
                    "{} already has a file named '{}' (or parts of one)",
                    dest_path, name
                )));
            }
            let part = |p: &crate::api::MediaItem| p.name.clone().unwrap_or_default();
            update_parts(
                client,
                auth,
                &parts,
                |p| (part(p), serde_json::json!({ "folderid": dest_id })),
                |p| (part(p), serde_json::json!({ "folderid": p.folderid })),
            )
            .await?;
            crate::info!("✓ Moved {} ({} parts) → {}", name, parts.len(), dest_path);
            return Ok(());
        }
    };
    let dest_id = resolve_target(Some(destination.to_string()), &folders, &folder_name)?;
    let dest_path = resolve_path(dest_id, &folder_name, &folders);
    let from = file_path(item, &folders, &folder_name);

    if item.folderid == Some(dest_id) {
        crate::info!("{} is already in {}", from, dest_path);
        return Ok(());
    }
    if files_in(client, auth, Some(dest_id), &media, complete)
        .await?
        .iter()
        .any(|m| m.name == item.name)
    {
        return Err(O2Error::Conflict(format!(
            "{} already has a file named '{}'",
            dest_path,
            item.name.as_deref().unwrap_or("?")
        )));
    }

    client
        .update_file(
            item.id,
            item.name.as_deref().unwrap_or(""),
            serde_json::json!({ "folderid": dest_id }),
            auth,
        )
        .await?;
    crate::info!("✓ Moved {} → {}", from, dest_path);
    Ok(())
}

/// Move folder `folder_id` (and everything in it) into `destination`.
async fn move_folder(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    destination: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
) -> Result<(), O2Error> {
    if is_root_folder(folder_id, folders) {
        return Err(O2Error::Invalid("refusing to move the root folder".into()));
    }
    let folder = folders
        .iter()
        .find(|f| f.id == folder_id)
        .ok_or_else(|| O2Error::NotFound(format!("folder {}", folder_id)))?;
    let dest_id = resolve_target(Some(destination.to_string()), folders, folder_name)?;
    let from = resolve_path(folder_id, folder_name, folders);
    let dest_path = resolve_path(dest_id, folder_name, folders);

    if folder.parentid == dest_id {
        crate::info!("{}/ is already in {}", from, dest_path);
        return Ok(());
    }
    if subtree_ids(folder_id, folders).contains(&dest_id) {
        return Err(O2Error::Invalid(format!(
            "can't move {}/ into itself ({})",
            from, dest_path
        )));
    }
    if folders
        .iter()
        .any(|f| f.parentid == dest_id && f.name == folder.name)
    {
        return Err(O2Error::Conflict(format!(
            "{} already has a folder named '{}'",
            dest_path, folder.name
        )));
    }

    client
        .update_folder(folder_id, &folder.name, dest_id, auth)
        .await?;
    crate::info!("✓ Moved {}/ → {}", from, dest_path);
    Ok(())
}

/// The extension of a file name (`None` if it has none). Case matters:
/// the server keeps `.JPG` when asked to rename to `.jpg`.
fn file_extension(name: &str) -> Option<&std::ffi::OsStr> {
    Path::new(name).extension()
}

/// Check a bare file or folder name given on the command line.
fn validate_name(name: &str) -> Result<&str, O2Error> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return Err(O2Error::Invalid(format!(
            "invalid name '{}' (use `o2cloud mv` to move between folders)",
            name
        )));
    }
    Ok(name)
}

/// Rename a file or folder (the new name is a bare name, not a path).
pub async fn rename_item(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    new_name: &str,
) -> Result<(), O2Error> {
    let new_name = validate_name(new_name)?;

    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, complete } =
        media_for_target(client, auth, target, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let item = match resolve_item(target, &folders, &folder_name, &media)? {
        Item::File(item) => item,
        Item::Folder(id) => {
            return rename_folder(client, auth, id, new_name, &folders, &folder_name).await
        }
        Item::Parts(name, parts) => {
            // Each part keeps its `.NNN`, which is the extension the
            // server keeps: only the name before it changes.
            if let Some(problem) = crate::api::file_name_problem(&part_name(new_name, 1)) {
                return Err(O2Error::Invalid(format!(
                    "its parts can't be named so ({}.001): {}",
                    new_name, problem
                )));
            }
            let ids: Vec<u64> = parts.iter().map(|p| p.id).collect();
            let there = files_in(client, auth, parts[0].folderid, &media, complete).await?;
            if name_taken(&there, new_name, &ids) {
                return Err(O2Error::Conflict(format!(
                    "a file named '{}' (or parts of one) already exists there",
                    new_name
                )));
            }
            let numbered = |p: &crate::api::MediaItem, base: &str| {
                let n = p
                    .name
                    .as_deref()
                    .and_then(|n| part_number(&name, n))
                    .unwrap_or(0);
                part_name(base, n)
            };
            update_parts(
                client,
                auth,
                &parts,
                |p| {
                    let new = numbered(p, new_name);
                    (numbered(p, &name), serde_json::json!({ "name": new }))
                },
                |p| {
                    let old = numbered(p, &name);
                    (numbered(p, new_name), serde_json::json!({ "name": old }))
                },
            )
            .await?;
            crate::info!("✓ Renamed {} → {} ({} parts)", name, new_name, parts.len());
            return Ok(());
        }
    };
    let from = file_path(item, &folders, &folder_name);
    // The server keeps a file's extension: it accepts a rename to
    // `notes.txt` for `notes.pdf` but stores `notes.pdf`.
    let current_name = item.name.as_deref().unwrap_or("");
    if file_extension(current_name) != file_extension(new_name) {
        return Err(O2Error::Invalid(format!(
            "O2 Cloud can't change a file's extension ('{}' → '{}'); \
             download it and upload it under the new name instead",
            current_name, new_name
        )));
    }
    if files_in(client, auth, item.folderid, &media, complete)
        .await?
        .iter()
        .any(|m| m.id != item.id && m.name.as_deref() == Some(new_name))
    {
        return Err(O2Error::Conflict(format!(
            "a file named '{}' already exists there",
            new_name
        )));
    }

    client
        .update_file(
            item.id,
            item.name.as_deref().unwrap_or(""),
            serde_json::json!({ "name": new_name }),
            auth,
        )
        .await?;
    crate::info!("✓ Renamed {} → {}", from, new_name);
    Ok(())
}

async fn rename_folder(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    new_name: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
) -> Result<(), O2Error> {
    if is_root_folder(folder_id, folders) {
        return Err(O2Error::Invalid(
            "refusing to rename the root folder".into(),
        ));
    }
    let folder = folders
        .iter()
        .find(|f| f.id == folder_id)
        .ok_or_else(|| O2Error::NotFound(format!("folder {}", folder_id)))?;
    let from = resolve_path(folder_id, folder_name, folders);
    if folder.name == new_name {
        crate::info!("{}/ is already called '{}'", from, new_name);
        return Ok(());
    }
    if folders
        .iter()
        .any(|f| f.id != folder_id && f.parentid == folder.parentid && f.name == new_name)
    {
        return Err(O2Error::Conflict(format!(
            "a folder named '{}' already exists there",
            new_name
        )));
    }

    client
        .update_folder(folder_id, new_name, folder.parentid, auth)
        .await?;
    crate::info!("✓ Renamed {}/ → {}/", from, new_name);
    Ok(())
}

// ------------------------------------------------------------------
// Copy / mkdir / quota
// ------------------------------------------------------------------

/// Copy a file into a folder on the server (nothing is downloaded),
/// optionally under a new name.
pub async fn copy_item(
    client: &O2Client,
    auth: &AuthConfig,
    source: &str,
    destination: &str,
    new_name: Option<&str>,
    json: bool,
) -> Result<(), O2Error> {
    let new_name = new_name.map(validate_name).transpose()?;

    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, complete } =
        media_for_target(client, auth, source, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let item = match resolve_item(source, &folders, &folder_name, &media)? {
        Item::File(item) => item,
        Item::Folder(_) => return Err(folder_unsupported("Copying")),
        Item::Parts(base, parts) => {
            let dest_id = resolve_target(Some(destination.to_string()), &folders, &folder_name)?;
            let dest_path = resolve_path(dest_id, &folder_name, &folders);
            let name = new_name.unwrap_or(&base);
            if let Some(problem) = crate::api::file_name_problem(&part_name(name, 1)) {
                return Err(O2Error::Invalid(format!(
                    "its parts can't be named so ({}.001): {}",
                    name, problem
                )));
            }
            let there = files_in(client, auth, Some(dest_id), &media, complete).await?;
            if name_taken(&there, name, &[]) {
                return Err(O2Error::Conflict(format!(
                    "{} already has a file named '{}' (or parts of one); use --name to \
                     give the copy another name",
                    dest_path, name
                )));
            }
            let mut ids = Vec::new();
            for (i, part) in parts.iter().enumerate() {
                match client
                    .copy_file(part.id, dest_id, Some(&part_name(name, i + 1)), auth)
                    .await
                {
                    Ok(id) => ids.push(id),
                    Err(e) => {
                        // Half a copy is no copy.
                        if !ids.is_empty() {
                            let _ = delete_files_batched(client, auth, &ids).await;
                        }
                        return Err(e);
                    }
                }
            }
            let to = if dest_path == "/" {
                format!("/{}", name)
            } else {
                format!("{}/{}", dest_path, name)
            };
            crate::info!("✓ Copied {} ({} parts) → {}", base, parts.len(), to);
            if json {
                print_json(&serde_json::json!({
                    "parts": ids,
                    "name": name,
                    "folderid": dest_id,
                    "path": to,
                    "source_parts": parts.iter().map(|p| p.id).collect::<Vec<_>>(),
                }));
            }
            return Ok(());
        }
    };
    let dest_id = resolve_target(Some(destination.to_string()), &folders, &folder_name)?;
    let dest_path = resolve_path(dest_id, &folder_name, &folders);
    let from = file_path(item, &folders, &folder_name);
    let name = new_name.or(item.name.as_deref()).unwrap_or("?");

    if files_in(client, auth, Some(dest_id), &media, complete)
        .await?
        .iter()
        .any(|m| m.name.as_deref() == Some(name))
    {
        return Err(O2Error::Conflict(format!(
            "{} already has a file named '{}' (use --name to give the copy another name)",
            dest_path, name
        )));
    }

    let id = client.copy_file(item.id, dest_id, new_name, auth).await?;
    let to = if dest_path == "/" {
        format!("/{}", name)
    } else {
        format!("{}/{}", dest_path, name)
    };
    crate::info!("✓ Copied {} → {} (id:{})", from, to, id);
    if json {
        print_json(&serde_json::json!({
            "id": id,
            "name": name,
            "folderid": dest_id,
            "path": to,
            "source": item.id,
        }));
    }
    Ok(())
}

/// Create a folder. `path` is absolute (`/a/b`) or relative to the root
/// (`a/b`). With `parents`, missing parent folders are created too and an
/// existing folder isn't an error, as with `mkdir -p`.
pub async fn make_folder(
    client: &O2Client,
    auth: &AuthConfig,
    path: &str,
    parents: bool,
    json: bool,
) -> Result<(), O2Error> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Err(O2Error::Invalid("the root folder already exists".into()));
    }
    for part in &parts {
        if *part == "." || *part == ".." {
            return Err(O2Error::Invalid(format!("invalid folder name '{}'", part)));
        }
    }

    let folders = client.get_all_folders(auth).await?;
    let mut current = folders
        .iter()
        .find(|f| f.name == "/")
        .map(|f| f.id)
        .ok_or_else(|| O2Error::NotFound("the root folder".into()))?;
    let mut shown = String::new();

    for (i, part) in parts.iter().enumerate() {
        shown.push('/');
        shown.push_str(part);
        let last = i == parts.len() - 1;
        // The server treats `Docs` and `docs` as different folders, but
        // the same name with its accents encoded otherwise is the same to
        // a person (#84): found as such, and a new one is made composed.
        match find_folder_entry(&folders, part, current, false) {
            Some(f) if last && !parents => {
                return Err(O2Error::Conflict(format!(
                    "{}/ already exists (id:{})",
                    shown, f.id
                )));
            }
            Some(f) => current = f.id,
            None if !last && !parents => {
                return Err(O2Error::NotFound(format!(
                    "folder {}/ (use -p to create missing parents)",
                    shown
                )));
            }
            None => {
                current = client
                    .create_folder(&crate::util::composed(part), current, auth)
                    .await?;
                crate::info!("✓ Created folder {}/ (id:{})", shown, current);
            }
        }
    }
    let created = !folders.iter().any(|f| f.id == current);
    if !created {
        crate::info!("{}/ already exists (id:{})", shown, current);
    }
    if json {
        print_json(&serde_json::json!({
            "id": current,
            "path": shown,
            "created": created,
        }));
    }
    Ok(())
}

/// Print the storage quota and usage.
pub async fn show_quota(client: &O2Client, auth: &AuthConfig, json: bool) -> Result<(), O2Error> {
    // The limits are extra: quota works without them.
    let (space, limits) = tokio::join!(client.storage_space(auth), client.account_limits(auth));
    let space = space?;
    let limits = limits.unwrap_or_default();
    if json {
        let mut v = serde_json::json!(space);
        v["limits"] = serde_json::json!(limits);
        print_json(&v);
        return Ok(());
    }
    if space.nolimit {
        println!("Used:   {} (no storage limit)", format_size(space.used));
    } else {
        let pct = if space.quota > 0 {
            space.used as f64 * 100.0 / space.quota as f64
        } else {
            0.0
        };
        println!(
            "Used:   {} of {} ({:.1}%)",
            format_size(space.used),
            format_size(space.quota),
            pct
        );
        println!("Free:   {}", format_size(space.free));
    }
    match limits.trash_expiry_minutes {
        Some(minutes) => println!(
            "Trash:  {} (deleted for good {} days after; `o2cloud trash` lists it)",
            format_size(space.softdeleted),
            minutes / (60 * 24)
        ),
        None => println!("Trash:  {}", format_size(space.softdeleted)),
    }
    Ok(())
}

/// Find exactly one file by path (`/docs/a.txt`) or by bare name
/// (`a.txt`, searched across all folders). Errors if nothing matches, or
/// if a bare name matches several files — deleting an arbitrary one of
/// them would be a guess.
fn find_file<'a>(
    target: &str,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    media: &'a [crate::api::MediaItem],
) -> Result<&'a crate::api::MediaItem, O2Error> {
    let not_found = || {
        O2Error::NotFound(format!(
            "'{}'. Use a numeric ID, a folder path, or a file path.",
            target
        ))
    };

    let (folder, name) = match target.rsplit_once('/') {
        Some((dir, name)) => {
            let dir = if dir.is_empty() { "/" } else { dir };
            let folder_id = resolve_target(Some(dir.to_string()), folders, folder_name)
                .map_err(|_| not_found())?;
            (Some(folder_id), name)
        }
        None => (None, target),
    };
    let in_place = |m: &&crate::api::MediaItem| folder.is_none() || m.folderid == folder;
    let mut matches: Vec<&crate::api::MediaItem> = media
        .iter()
        .filter(in_place)
        .filter(|m| m.name.as_deref() == Some(name))
        .collect();
    // Else the name with its accents encoded otherwise (a path pasted
    // from macOS, #84); more than one is ambiguous, as below.
    if matches.is_empty() {
        let key = crate::util::match_key(name);
        matches = media
            .iter()
            .filter(in_place)
            .filter(|m| m.name.as_deref().map(crate::util::match_key) == Some(key.clone()))
            .collect();
    }

    match matches.as_slice() {
        [] => Err(not_found()),
        [item] => Ok(item),
        many => {
            let listing: Vec<String> = many
                .iter()
                .map(|m| format!("  {:<12}  {}", m.id, file_path(m, folders, folder_name)))
                .collect();
            Err(O2Error::Ambiguous(format!(
                "'{}' is ambiguous — {} files have that name:\n{}\nUse the ID or the full path.",
                target,
                many.len(),
                listing.join("\n")
            )))
        }
    }
}

/// The account's root folder (`/`). Deleting it would trash everything.
fn is_root_folder(folder_id: u64, folders: &[crate::api::FolderEntry]) -> bool {
    folders.iter().any(|f| f.id == folder_id && f.name == "/")
}

/// Guard, confirm, then delete a folder.
#[allow(clippy::too_many_arguments)]
async fn delete_folder_checked(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    media: &[crate::api::MediaItem],
    recursive: bool,
    assume_yes: bool,
) -> Result<(), O2Error> {
    if is_root_folder(folder_id, folders) {
        return Err(O2Error::Invalid(
            "refusing to delete the root folder".into(),
        ));
    }
    let path = resolve_path(folder_id, folder_name, folders);
    if !confirm_recursive_delete(folder_id, &path, folders, media, recursive, assume_yes)? {
        eprintln!("Aborted.");
        return Ok(());
    }
    delete_folder(client, auth, folder_id, folders, media, recursive).await
}

/// Count all files and subfolders nested (at any depth) under `folder_id`.
fn count_recursive(
    folder_id: u64,
    folders: &[crate::api::FolderEntry],
    media: &[crate::api::MediaItem],
) -> (usize, usize) {
    let mut files = media
        .iter()
        .filter(|m| m.folderid == Some(folder_id))
        .count();
    let mut dirs = 0usize;
    for child in folders.iter().filter(|f| f.parentid == folder_id) {
        dirs += 1;
        let (child_files, child_dirs) = count_recursive(child.id, folders, media);
        files += child_files;
        dirs += child_dirs;
    }
    (files, dirs)
}

/// For a recursive delete with non-empty contents, ask the user to
/// confirm before anything is destroyed. Returns `Ok(true)` if the
/// delete should proceed. Non-recursive deletes and empty folders
/// always proceed without prompting.
fn confirm_recursive_delete(
    folder_id: u64,
    path: &str,
    folders: &[crate::api::FolderEntry],
    media: &[crate::api::MediaItem],
    recursive: bool,
    assume_yes: bool,
) -> Result<bool, O2Error> {
    if !recursive || assume_yes {
        return Ok(true);
    }
    let (files, dirs) = count_recursive(folder_id, folders, media);
    if files == 0 && dirs == 0 {
        return Ok(true);
    }

    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        return Err(O2Error::Invalid(format!(
            "refusing to delete {}/ ({} file(s), {} subfolder(s)) without a TTY; \
                 re-run with --yes (-y) to confirm non-interactively",
            path, files, dirs
        )));
    }

    eprint!(
        "⚠ This will move {}/ and its {} file(s) and {} subfolder(s) to the trash. Continue? [y/N] ",
        path, files, dirs
    );
    let mut input = String::new();
    std::io::stdin()
        .read_line(&mut input)
        .map_err(O2Error::Io)?;
    Ok(input.trim().eq_ignore_ascii_case("y"))
}

async fn delete_folder(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    folders: &[crate::api::FolderEntry],
    media: &[crate::api::MediaItem],
    recursive: bool,
) -> Result<(), O2Error> {
    let name = folders
        .iter()
        .find(|f| f.id == folder_id)
        .map(|f| f.name.as_str())
        .unwrap_or("?");

    // Count contents
    let file_count = media
        .iter()
        .filter(|m| m.folderid == Some(folder_id))
        .count();
    let child_dirs: Vec<_> = folders.iter().filter(|f| f.parentid == folder_id).collect();

    if !recursive && (!child_dirs.is_empty() || file_count > 0) {
        return Err(O2Error::Invalid(format!(
            "{}/ contains {} files and {} subfolders; use --recursive (-r) \
                 to delete the folder and all its contents",
            name,
            file_count,
            child_dirs.len()
        )));
    }

    // Recursively delete child folders
    for child in &child_dirs {
        Box::pin(delete_folder(client, auth, child.id, folders, media, true)).await?;
    }

    let files: Vec<u64> = media
        .iter()
        .filter(|m| m.folderid == Some(folder_id))
        .map(|m| m.id)
        .collect();
    delete_files_batched(client, auth, &files).await?;

    // Delete the folder itself
    client.delete_folder(folder_id, auth).await?;
    crate::info!("✓ Deleted folder {}/ (id:{})", name, folder_id);
    Ok(())
}

/// Whether `err` is a SAPI error with the given code (e.g. `MED-1025`),
/// in a 200's error envelope or a 4xx's: the code means the same.
fn is_sapi_code(err: &O2Error, code: &str) -> bool {
    err.sapi_code() == Some(code)
}

/// Soft-delete files in batches. The server caps the number of IDs per
/// request but doesn't say what the cap is: a batch over it fails with
/// MED-1025, so halve the batch and retry.
async fn delete_files_batched(
    client: &O2Client,
    auth: &AuthConfig,
    ids: &[u64],
) -> Result<(), O2Error> {
    let mut batch = 1000;
    let mut rest = ids;
    while !rest.is_empty() {
        let chunk = &rest[..batch.min(rest.len())];
        match client.delete_files(chunk, auth).await {
            Ok(()) => {}
            Err(e) if is_sapi_code(&e, "MED-1025") && chunk.len() > 1 => {
                batch = chunk.len() / 2;
                continue;
            }
            Err(e) if is_sapi_code(&e, "MED-1022") => {
                delete_files_skipping_trashed(client, auth, chunk).await?
            }
            Err(e) => return Err(e),
        }
        rest = &rest[chunk.len()..];
    }
    Ok(())
}

/// Delete a batch the server rejected with MED-1022 ("File already soft
/// deleted"): one trashed file fails the whole request, so split the
/// batch until the trashed files are isolated, and skip them.
async fn delete_files_skipping_trashed(
    client: &O2Client,
    auth: &AuthConfig,
    ids: &[u64],
) -> Result<(), O2Error> {
    if ids.len() <= 1 {
        return Ok(());
    }
    let (left, right) = ids.split_at(ids.len() / 2);
    for half in [left, right] {
        match client.delete_files(half, auth).await {
            Ok(()) => {}
            Err(e) if is_sapi_code(&e, "MED-1022") => {
                Box::pin(delete_files_skipping_trashed(client, auth, half)).await?
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Soft-delete a file by media ID (move to trash).
async fn delete_file(
    client: &O2Client,
    auth: &AuthConfig,
    item: &crate::api::MediaItem,
) -> Result<(), O2Error> {
    let media_id = item.id;
    let name = item.name.as_deref().unwrap_or("?");

    crate::info!("→ Deleting {} ({})...", name, media_id);
    client.delete_files(&[media_id], auth).await?;
    crate::info!("✓ Deleted {} ({})", name, media_id);
    Ok(())
}

#[cfg(test)]
mod tests {

    #[cfg(unix)]
    #[test]
    fn test_broken_links_are_skipped() {
        // #61: a link to something gone (a venv's removed interpreter) is
        // skipped by the walk and by the zip, not fatal.
        let tmp = std::env::temp_dir().join(format!("o2-broken-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("bin")).unwrap();
        std::fs::write(tmp.join("a.txt"), b"hi").unwrap();
        std::os::unix::fs::symlink("/does/not/exist", tmp.join("bin/python")).unwrap();
        std::os::unix::fs::symlink(tmp.join("a.txt"), tmp.join("ok-link.txt")).unwrap();
        let mut entries = Vec::new();
        let mut skipped = 0;
        walk_dir(&tmp, &mut entries, &mut skipped).unwrap();
        let files: Vec<String> = entries
            .iter()
            .filter(|(_, d)| !d)
            .map(|(p, _)| p.strip_prefix(&tmp).unwrap().display().to_string())
            .collect();
        assert!(files.contains(&"a.txt".to_string()), "{files:?}");
        // A link to a file that exists is still followed.
        assert!(files.contains(&"ok-link.txt".to_string()), "{files:?}");
        assert!(!files.iter().any(|f| f.ends_with("python")), "{files:?}");
        let zip_path =
            std::env::temp_dir().join(format!("o2-broken-link-{}.zip", std::process::id()));
        zipup::build_zip(&tmp, &zip_path).unwrap();
        let names: Vec<String> = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap())
            .unwrap()
            .file_names()
            .filter_map(|n| n.ok().map(|n| n.into_owned()))
            .collect();
        assert!(names.contains(&"a.txt".to_string()), "{names:?}");
        assert!(!names.iter().any(|n| n.ends_with("python")), "{names:?}");
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_file(&zip_path);
    }

    #[tokio::test]
    async fn test_waits_while_o2_validates() {
        use std::time::Duration;
        let validating = || {
            O2Error::api_coded(
                "MED-1017",
                "Delete failed: Operation forbidden on a media not yet validated (MED-1017)",
            )
        };
        // O2 still checking the file for a while: waited for, then done.
        let mut tries = 0;
        let result = waiting_for_validation(
            "a.txt",
            Duration::from_secs(5),
            Duration::from_millis(5),
            || {
                tries += 1;
                let r = if tries < 4 {
                    Err(validating())
                } else {
                    Ok(tries)
                };
                async move { r }
            },
        )
        .await;
        assert_eq!(result.unwrap(), 4);
        // Any other error is not waited for.
        let mut tries = 0;
        let result: Result<(), O2Error> = waiting_for_validation(
            "a.txt",
            Duration::from_secs(5),
            Duration::from_millis(5),
            || {
                tries += 1;
                async { Err(O2Error::api("Delete failed: no such file")) }
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!(tries, 1);
        // Still validating after the patience runs out: the error comes back.
        let result: Result<(), O2Error> = waiting_for_validation(
            "a.txt",
            Duration::from_millis(30),
            Duration::from_millis(10),
            || async { Err(validating()) },
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("MED-1017"));
    }
    use super::*;

    /// A SAPI code is the same with any status.
    #[test]
    fn test_sapi_code_with_any_status() {
        let coded = O2Error::api_coded("MED-1022", "Delete failed: (MED-1022)");
        assert!(is_sapi_code(&coded, "MED-1022"));
        assert!(!is_sapi_code(&coded, "MED-1025"));
        let text_only = O2Error::api("Delete failed: (MED-1022)");
        assert!(!is_sapi_code(&text_only, "MED-1022"));
    }

    /// A rejected upload says why, keeping the error's kind.
    #[test]
    fn test_explain_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let heic = dir.path().join("photo.jpg");
        let mut bytes = b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic".to_vec();
        bytes.extend([7u8; 2000]);
        std::fs::write(&heic, &bytes).unwrap();
        let rejected = || O2Error::api_coded("MED-1050", "Upload failed: not supported (MED-1050)");
        let e = explain_rejection(rejected(), &heic);
        assert!(e.to_string().contains("named .jpg"), "{e}");
        assert!(
            e.to_string()
                .contains("Upload failed: not supported (MED-1050)"),
            "{e}"
        );
        assert_eq!(e.sapi_code(), Some("MED-1050"));
        // Another code, or a file that is what it says: as it was.
        let other = O2Error::api_coded("MED-1004", "Quota exceeded (MED-1004)");
        assert_eq!(
            explain_rejection(other, &heic).to_string(),
            "API error: Quota exceeded (MED-1004)"
        );
        let txt = dir.path().join("a.txt");
        std::fs::write(&txt, b"hello").unwrap();
        assert_eq!(
            explain_rejection(rejected(), &txt).to_string(),
            rejected().to_string()
        );
        // Not an API error: untouched.
        assert!(matches!(
            explain_rejection(O2Error::NotLoggedIn, &heic),
            O2Error::NotLoggedIn
        ));
    }

    #[test]
    fn test_build_zip_produces_readable_archive() {
        let tmp = std::env::temp_dir().join(format!("o2cli_test_zip_{}", std::process::id()));
        let src = tmp.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.txt"), b"hello").unwrap();
        std::fs::write(src.join("sub").join("b.txt"), b"world").unwrap();

        let zip_path = tmp.join("out.zip");
        let size = zipup::build_zip(&src, &zip_path).unwrap();
        assert_eq!(size, std::fs::metadata(&zip_path).unwrap().len());

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap()).unwrap();
        let mut names: Vec<String> = archive
            .file_names()
            .map(|n| n.unwrap().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["a.txt", "sub/b.txt"]);

        let mut contents = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("sub/b.txt").unwrap(), &mut contents)
            .unwrap();
        assert_eq!(contents, "world");

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_safe_local_file_name() {
        assert_eq!(
            safe_local_file_name("photo.jpg", false).as_deref(),
            Some("photo.jpg")
        );
        assert_eq!(
            safe_local_file_name("../../.bashrc", false).as_deref(),
            Some(".bashrc")
        );
        assert_eq!(
            safe_local_file_name("/etc/passwd", false).as_deref(),
            Some("passwd")
        );
        assert_eq!(
            safe_local_file_name("..\\evil.exe", false).as_deref(),
            Some("evil.exe")
        );
        assert_eq!(safe_local_file_name("", false), None);
        assert_eq!(safe_local_file_name("..", false), None);
        assert_eq!(safe_local_file_name("dir/", false), None);
        // Names Windows can't hold, whatever the system the test runs on:
        // a `:` would write into a stream of another file, `D:x` onto
        // another drive, `CON` into the console.
        let win = |n| safe_local_file_name(n, true);
        assert_eq!(win("foto:1.jpg").as_deref(), Some("foto_1.jpg"));
        assert_eq!(win("D:x.bin").as_deref(), Some("D_x.bin"));
        assert_eq!(win("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(win("nul").as_deref(), Some("_nul"));
        assert_eq!(win("a?b*c\"<d>|.txt").as_deref(), Some("a_b_c__d__.txt"));
        assert_eq!(win("informe. ").as_deref(), Some("informe"));
        assert_eq!(win("...").as_deref(), None);
        assert_eq!(win("0.bin").as_deref(), Some("0.bin"));
        assert_eq!(win("Viaje 😀.jpg").as_deref(), Some("Viaje 😀.jpg"));
        // Elsewhere those are ordinary characters; control ones never are.
        assert_eq!(
            safe_local_file_name("foto:1.jpg", false).as_deref(),
            Some("foto:1.jpg")
        );
        assert_eq!(
            safe_local_file_name("a\tb.txt", false).as_deref(),
            Some("a_b.txt")
        );
    }

    fn media(
        id: u64,
        name: &str,
        folder: u64,
        size: u64,
        md: u64,
        date: u64,
    ) -> crate::api::MediaItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "folderid": folder, "size": size,
            "modificationdate": md, "date": date,
        }))
        .unwrap()
    }

    #[test]
    fn test_is_numbered_copy() {
        assert!(is_numbered_copy("a (1).txt", "a.txt"));
        assert!(is_numbered_copy("a (12).txt", "a.txt"));
        assert!(is_numbered_copy("p.zip (2).001", "p.zip.001"));
        assert!(is_numbered_copy("noext (3)", "noext"));
        for c in [
            "a.txt",
            "a (x).txt",
            "a ().txt",
            "a(1).txt",
            "b (1).txt",
            "a (1).jpg",
        ] {
            assert!(!is_numbered_copy(c, "a.txt"), "{c}");
        }
    }

    #[test]
    fn test_landed() {
        let want = LandedWant {
            folder: 7,
            name: "x.zip.003".into(),
            renamed_too: false,
            size: 100,
            sent_ms: 50_000,
            not_these: [9].into_iter().collect(),
        };
        let since = 1_000;
        let good = media(20, "x.zip.003", 7, 100, 50_000, 2_000);
        assert_eq!(landed(std::slice::from_ref(&good), &want, since), Some(20));
        // The date sent within 2 s; the oldest of two.
        let near = media(15, "x.zip.003", 7, 100, 51_500, 3_000);
        assert_eq!(landed(&[good.clone(), near], &want, since), Some(15));
        for wrong in [
            media(21, "x.zip.004", 7, 100, 50_000, 2_000),
            media(21, "x.zip.003", 8, 100, 50_000, 2_000),
            media(21, "x.zip.003", 7, 99, 50_000, 2_000),
            media(21, "x.zip.003", 7, 100, 53_000, 2_000),
            // Uploaded before this piece started: an earlier copy.
            media(21, "x.zip.003", 7, 100, 50_000, 999),
            // An old copy being replaced: never.
            media(9, "x.zip.003", 7, 100, 50_000, 2_000),
            // Renamed by the server, when that isn't expected.
            media(21, "x.zip (1).003", 7, 100, 50_000, 2_000),
        ] {
            assert_eq!(
                landed(std::slice::from_ref(&wrong), &want, since),
                None,
                "{wrong:?}"
            );
        }
        // Without its dates it can't be told: not taken.
        let mut no_dates = good.clone();
        no_dates.date = None;
        assert_eq!(landed(&[no_dates], &want, since), None);
        let mut no_md = good;
        no_md.modificationdate = None;
        assert_eq!(landed(&[no_md], &want, since), None);
        // A numbered copy when the server may name it so.
        let renamed = LandedWant {
            renamed_too: true,
            name: "a.jpg".into(),
            ..want
        };
        assert_eq!(
            landed(
                &[media(30, "a (1).jpg", 7, 100, 50_000, 2_000)],
                &renamed,
                since
            ),
            Some(30)
        );
        // Its very name before a numbered copy, even an older one.
        assert_eq!(
            landed(
                &[
                    media(30, "a (1).jpg", 7, 100, 50_000, 2_000),
                    media(31, "a.jpg", 7, 100, 50_000, 2_000)
                ],
                &renamed,
                since
            ),
            Some(31)
        );
    }

    #[test]
    fn test_landed_patience() {
        let p = |b: u64| patience_for(b).as_secs();
        assert_eq!(p(0), 120);
        assert_eq!(p(1_000_000_000), 360);
        assert_eq!(p(4_000_000_000), 1080);
        assert_eq!(p(10_000_000_000), 1200);
    }

    #[tokio::test(start_paused = true)]
    async fn test_poll_landed() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let patience = std::time::Duration::from_secs(300);
        // Found on the 3rd try (after 10 + 20 + 40 s).
        let tries = AtomicUsize::new(0);
        let start = tokio::time::Instant::now();
        let found = poll_landed(patience, || async {
            let n = tries.fetch_add(1, Ordering::Relaxed) + 1;
            Ok((n == 3).then_some(42))
        })
        .await
        .unwrap();
        assert_eq!(found, Some(42));
        assert_eq!(start.elapsed().as_secs(), 70);
        // Never: None once the patience is over, errors tried again.
        let start = tokio::time::Instant::now();
        let found = poll_landed(patience, || async { Err(O2Error::api("busy")) })
            .await
            .unwrap();
        assert_eq!(found, None);
        assert_eq!(start.elapsed().as_secs(), 300);
        // A lost session stops it at once.
        let start = tokio::time::Instant::now();
        let lost = poll_landed(patience, || async { Err(O2Error::SessionExpired) }).await;
        assert!(matches!(lost, Err(O2Error::SessionExpired)));
        assert_eq!(start.elapsed().as_secs(), 10);
    }

    #[test]
    fn test_find_folder_accents() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        let (nfc, nfd) = ("canci\u{f3}n", "cancio\u{301}n");
        let folders = vec![f(1, "/", 0), f(5, nfc, 1), f(6, "otra", 1)];
        // A decomposed local name finds the composed folder, and the other
        // way round; not in another parent, and not with `exact`.
        assert_eq!(find_folder(&folders, nfd, 1), Some(5));
        assert_eq!(find_folder(&folders, nfc, 1), Some(5));
        assert_eq!(find_folder(&folders, nfd, 6), None);
        assert!(find_folder_entry(&folders, nfd, 1, true).is_none());
        assert_eq!(
            find_folder_entry(&folders, nfc, 1, true).map(|f| f.id),
            Some(5)
        );
        // Case still counts.
        assert_eq!(find_folder(&folders, "Canci\u{f3}n", 1), None);
        // Both in the cloud: the very name first, else the composed one,
        // else the oldest.
        let twins = vec![f(1, "/", 0), f(7, nfd, 1), f(9, nfc, 1)];
        assert_eq!(find_folder(&twins, nfd, 1), Some(7));
        assert_eq!(find_folder(&twins, nfc, 1), Some(9));
        let other = "cancio\u{301}n\u{1F600}";
        assert_eq!(find_folder(&twins, other, 1), Some(7));
        let three = vec![
            f(1, "/", 0),
            f(5, "e\u{301}e\u{301}", 1),
            f(9, "\u{e9}\u{e9}", 1),
        ];
        assert_eq!(find_folder(&three, "e\u{301}\u{e9}", 1), Some(9));
        let decomposed = vec![
            f(1, "/", 0),
            f(8, "e\u{301}e\u{301}", 1),
            f(4, "e\u{301}\u{e9}", 1),
        ];
        assert_eq!(find_folder(&decomposed, "\u{e9}\u{e9}", 1), Some(4));
    }

    #[test]
    fn test_accent_twins() {
        let e = |p: &str, d| (PathBuf::from(p), d);
        let entries = vec![
            e("/l/a", true),
            e("/l/a/cancio\u{301}n.txt", false),
            e("/l/a/canci\u{f3}n.txt", false),
            // A folder of that name isn't a file's twin.
            e("/l/a/canci\u{f3}n", true),
            e("/l/a/sub", true),
            e("/l/a/sub/canci\u{f3}n.txt", false),
            // A folder and a file are apart in the cloud.
            e("/l/a/sub/cancio\u{301}n.txt", true),
            // Kept as one by O2 Cloud (emoji): not this, said elsewhere.
            e("/l/a/x \u{1F600}.txt", false),
            e("/l/a/x \u{1F389}.txt", false),
        ];
        let twins = accent_twins(&entries);
        let mut got: Vec<_> = twins
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec!["/l/a/cancio\u{301}n.txt", "/l/a/canci\u{f3}n.txt"]
        );
    }

    #[test]
    fn test_spelling() {
        let (nfc, nfd) = ("canci\u{f3}n.txt", "cancio\u{301}n.txt");
        let mut existing = ExistingFiles::new();
        existing.add(1, nfc.into(), 4, 10);
        // Matched under the cloud's name, from either side.
        assert_eq!(existing.spelling(Some(1), nfd, false), nfc);
        assert_eq!(existing.spelling(Some(1), nfc, false), nfc);
        // A sibling twin locally: as it is.
        assert_eq!(existing.spelling(Some(1), nfd, true), nfd);
        // Not there: composed, emoji kept (O2 Cloud drops them itself).
        assert_eq!(existing.spelling(Some(2), nfd, false), nfc);
        assert_eq!(existing.spelling(None, nfd, false), nfc);
        assert_eq!(
            existing.spelling(None, "e\u{301} \u{1F600}.txt", false),
            "\u{e9} \u{1F600}.txt"
        );
        // Its very name with emoji: as it is, as before.
        assert_eq!(
            existing.spelling(Some(1), "canci\u{f3}n\u{1F600}.txt", false),
            "canci\u{f3}n\u{1F600}.txt"
        );
        // In parts: the parts' base name counts (decomposed in the cloud).
        existing.add(1, "bige\u{301}.iso.001".into(), 9, 20);
        existing.add(1, "bige\u{301}.iso.002".into(), 9, 21);
        assert_eq!(
            existing.spelling(Some(1), "big\u{e9}.iso", false),
            "bige\u{301}.iso"
        );
        // A third spelling locally: the composed one, though newer.
        let (nfd2, mixed, nfc2) = ("e\u{301}e\u{301}", "e\u{301}\u{e9}", "\u{e9}\u{e9}");
        let mut three = ExistingFiles::new();
        three.add(1, nfd2.into(), 1, 5);
        three.add(1, nfc2.into(), 1, 9);
        assert_eq!(three.spelling(Some(1), mixed, false), nfc2);
        // Both spellings in the cloud: the very one, else the composed,
        // else the oldest.
        let mut twins = ExistingFiles::new();
        twins.add(1, nfd.into(), 4, 30);
        twins.add(1, nfc.into(), 4, 31);
        assert_eq!(twins.spelling(Some(1), nfd, false), nfd);
        assert_eq!(twins.spelling(Some(1), nfc, false), nfc);
        // Its very name but for emoji: as it is, as before.
        assert_eq!(
            twins.spelling(Some(1), "canci\u{f3}n\u{1F600}.txt", false),
            "canci\u{f3}n\u{1F600}.txt"
        );
        assert_eq!(
            twins.spelling(Some(1), "canci\u{f3}n.TXT", false),
            "canci\u{f3}n.TXT"
        );
        let mut old = ExistingFiles::new();
        old.add(1, "e\u{301}e\u{301}".into(), 1, 50);
        old.add(1, "e\u{301}\u{e9}".into(), 1, 40);
        old.add(1, "e\u{301}\u{e9}".into(), 1, 60);
        assert_eq!(
            old.spelling(Some(1), "\u{e9}\u{e9}", false),
            "e\u{301}\u{e9}"
        );
        // The twins' files are not merged under one name.
        assert_eq!(twins.get(&(1, nfd.into())), Some(&vec![(4, 30)]));
        assert_eq!(twins.get(&(1, nfc.into())), Some(&vec![(4, 31)]));
    }

    #[test]
    fn test_folders_to_create_accents() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        // The cloud has /bk/canción/sub composed; locally decomposed.
        let folders = vec![
            f(1, "/", 0),
            f(2, "bk", 1),
            f(3, "canci\u{f3}n", 2),
            f(4, "sub", 3),
        ];
        let d = |p: &str| (PathBuf::from(p), true);
        let entries = vec![
            d("/l/bk"),
            d("/l/bk/cancio\u{301}n"),
            d("/l/bk/cancio\u{301}n/sub"),
            d("/l/bk/cancio\u{301}n/nueva"),
        ];
        let dir = Path::new("/l/bk");
        let none = HashSet::new();
        assert_eq!(
            folders_to_create(dir, &entries, Some("bk"), &folders, 1, &none),
            1
        );
        // Two new local folders differing only so: one, composed...
        let mut both = entries.clone();
        both.push(d("/l/bk/nu\u{e9}vo"));
        both.push(d("/l/bk/nue\u{301}vo"));
        assert_eq!(
            folders_to_create(dir, &both, Some("bk"), &folders, 1, &none),
            2
        );
        // ...but as twins, each its own.
        let twins = accent_twins(&both);
        assert_eq!(
            folders_to_create(dir, &both, Some("bk"), &folders, 1, &twins),
            3
        );
        // A twin matches only its very name in the cloud.
        let mut with_cloud = both.clone();
        with_cloud.push(d("/l/bk/canci\u{f3}n"));
        let twins = accent_twins(&with_cloud);
        assert_eq!(
            folders_to_create(dir, &with_cloud, Some("bk"), &folders, 1, &twins),
            5
        );
    }

    #[test]
    fn test_decide_accents() {
        // A local decomposed name, matched by its cloud spelling: the same
        // file, and a local `name.001` next to it is still not its part.
        // Here the cloud's is decomposed, the local one composed.
        let (nfd, nfc) = ("canci\u{f3}n.bin", "cancio\u{301}n.bin");
        let mut existing = ExistingFiles::new();
        existing.add(1, nfc.into(), 5, 10);
        existing.add(1, format!("{}.001", nfc), 3, 11);
        let mdates = HashMap::new();
        let name = existing.spelling(Some(1), nfd, false);
        assert_eq!(name, nfc);
        let opts = UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            update: true,
            dry_run: false,
            on_conflict: OnConflict::Skip,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let siblings: HashSet<String> = [nfd.to_string(), format!("{}.001", nfd)]
            .iter()
            .map(|n| crate::util::match_key(n))
            .collect();
        assert!(matches!(
            decide(&name, 5, 0, Some(1), &existing, &mdates, &siblings, &opts),
            Decision::Unchanged
        ));
        // Without the local `name.001`, the cloud's is a part of it.
        let alone: HashSet<String> = [crate::util::match_key(nfd)].into();
        assert!(!matches!(
            decide(&name, 5, 0, Some(1), &existing, &mdates, &alone, &opts),
            Decision::Unchanged
        ));
    }

    #[test]
    fn test_folders_to_create() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        // The cloud has /bk and /bk/a; locally bk/{a/x, b/y/z}.
        let folders = vec![f(1, "/", 0), f(2, "bk", 1), f(3, "a", 2)];
        let d = |p: &str| (PathBuf::from(p), true);
        let entries = vec![
            d("/l/bk"),
            d("/l/bk/a"),
            d("/l/bk/a/x"),
            d("/l/bk/b"),
            d("/l/bk/b/y"),
            d("/l/bk/b/y/z"),
            (PathBuf::from("/l/bk/a/file.txt"), false),
        ];
        let dir = Path::new("/l/bk");
        // a/x, b, b/y, b/y/z.
        assert_eq!(
            folders_to_create(dir, &entries, Some("bk"), &folders, 1, &HashSet::new()),
            4
        );
        // Into a new top folder: everything, itself included.
        assert_eq!(
            folders_to_create(dir, &entries, Some("new"), &folders, 1, &HashSet::new()),
            6
        );
        // A root's contents go straight into the target (here /bk).
        assert_eq!(
            folders_to_create(dir, &entries, None, &folders, 2, &HashSet::new()),
            4
        );
        assert_eq!(
            folders_to_create(dir, &entries[..1], Some("bk"), &folders, 1, &HashSet::new()),
            0
        );
        // Two local names O2 Cloud keeps as one folder count once, and so
        // does what is inside them under one name.
        let twins = vec![
            d("/l/bk"),
            d("/l/bk/trip 📷"),
            d("/l/bk/trip 🎉"),
            d("/l/bk/trip 📷/day"),
            d("/l/bk/trip 🎉/day"),
        ];
        assert_eq!(
            folders_to_create(dir, &twins, Some("bk"), &folders, 1, &HashSet::new()),
            2
        );
    }

    #[test]
    fn test_folder_limit_problem() {
        let max = crate::api::MAX_FOLDERS;
        assert_eq!(folder_limit_problem(4, 0, max - 4), None);
        let m = folder_limit_problem(4, 0, max - 3).unwrap();
        assert!(
            m.contains("9997 new") && m.contains("FOL-1035") && !m.contains("trash"),
            "{m}"
        );
        assert_eq!(folder_limit_problem(4, 10, max - 14), None);
        let m = folder_limit_problem(4, 10, max - 13).unwrap();
        assert!(m.contains("10 in the trash"), "{m}");
        // pinta101's backup (discussion #76) into a nearly empty account.
        assert!(folder_limit_problem(4, 0, 34_803).is_some());
    }

    #[test]
    fn test_resolve_path() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 2,
                name: "docs".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 3,
                name: "images".into(),
                parentid: 2,
            },
        ];
        let folder_name: std::collections::HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();

        assert_eq!(resolve_path(1, &folder_name, &folders), "/");
        assert_eq!(resolve_path(2, &folder_name, &folders), "/docs");
        assert_eq!(resolve_path(3, &folder_name, &folders), "/docs/images");
    }

    #[test]
    fn test_resolve_target_by_id() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 42,
                name: "stuff".into(),
                parentid: 1,
            },
        ];
        let folder_name: std::collections::HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();

        assert_eq!(
            resolve_target(Some("42".into()), &folders, &folder_name).unwrap(),
            42
        );
        assert_eq!(resolve_target(None, &folders, &folder_name).unwrap(), 1);
    }

    #[test]
    fn test_resolve_target_by_id_not_found() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 42,
                name: "stuff".into(),
                parentid: 1,
            },
        ];
        let folder_name: std::collections::HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();

        assert!(resolve_target(Some("999".into()), &folders, &folder_name).is_err());
    }

    #[test]
    fn test_resolve_target_by_path() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 2,
                name: "docs".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 3,
                name: "images".into(),
                parentid: 2,
            },
        ];
        let folder_name: std::collections::HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();

        assert_eq!(
            resolve_target(Some("/docs".into()), &folders, &folder_name).unwrap(),
            2
        );
        assert_eq!(
            resolve_target(Some("/docs/images".into()), &folders, &folder_name).unwrap(),
            3
        );
    }

    #[test]
    fn test_resolve_target_not_found() {
        let folders = vec![crate::api::FolderEntry {
            id: 1,
            name: "/".into(),
            parentid: 0,
        }];
        let folder_name = std::collections::HashMap::from([(1u64, "/".into())]);

        assert!(resolve_target(Some("/nope".into()), &folders, &folder_name).is_err());
    }

    fn sample_tree() -> (
        Vec<crate::api::FolderEntry>,
        HashMap<u64, String>,
        Vec<crate::api::MediaItem>,
    ) {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 2,
                name: "docs".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 3,
                name: "2024".into(),
                parentid: 1,
            },
        ];
        let folder_name = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 100, "name": "a.txt", "folderid": 2},
                {"id": 101, "name": "dup.txt", "folderid": 2},
                {"id": 102, "name": "dup.txt", "folderid": 3},
                {"id": 103, "name": "root.txt", "folderid": 1}
            ]"#,
        )
        .unwrap();
        (folders, folder_name, media)
    }

    #[test]
    fn test_resolve_target_numeric_name_fallback() {
        let (folders, folder_name, _) = sample_tree();
        // "2024" is not a folder ID, but it is a folder name under root.
        assert_eq!(
            resolve_target(Some("2024".into()), &folders, &folder_name).unwrap(),
            3
        );
        // A real ID still wins.
        assert_eq!(
            resolve_target(Some("2".into()), &folders, &folder_name).unwrap(),
            2
        );
    }

    #[test]
    fn test_find_file() {
        let (folders, folder_name, media) = sample_tree();
        let find = |t: &str| find_file(t, &folders, &folder_name, &media).map(|m| m.id);

        assert_eq!(find("a.txt").unwrap(), 100);
        assert_eq!(find("/docs/a.txt").unwrap(), 100);
        assert_eq!(find("/root.txt").unwrap(), 103);
        assert_eq!(find("/2024/dup.txt").unwrap(), 102);
        // Same bare name in two folders: refuse to guess.
        let err = find("dup.txt").unwrap_err().to_string();
        assert!(err.starts_with("'dup.txt' is ambiguous"), "{err}");
        assert!(err.contains("101           /docs/dup.txt"), "{err}");
        assert!(err.contains("102           /2024/dup.txt"), "{err}");
        assert!(find("missing.txt").is_err());
        assert!(find("/nope/a.txt").is_err());
        assert!(find("/2024/a.txt").is_err());
    }

    #[test]
    fn test_paths_with_accents() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        let (nfc, nfd) = ("canci\u{f3}n", "cancio\u{301}n");
        let folders = vec![
            f(1, "/", 0),
            f(2, nfc, 1),
            f(3, "D\u{fa}o", 1),
            f(4, "Due\u{301}", 1),
            f(5, "du\u{301}o", 1),
            f(6, "a\u{301}a\u{301}", 1),
            f(7, "\u{e1}\u{e1}", 1),
        ];
        let names: HashMap<u64, String> = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let at = |p: &str| resolve_target(Some(p.into()), &folders, &names).unwrap();
        // Either encoding finds the folder; case only after that.
        assert_eq!(at(&format!("/{}", nfd)), 2);
        assert_eq!(at(&format!("/{}", nfc)), 2);
        assert_eq!(at("/d\u{fa}o"), 5);
        // Twins: the composed one, though newer.
        assert_eq!(at("/a\u{301}\u{e1}"), 7);
        let files = vec![
            media(100, "a\u{f1}o.txt", 2, 1, 0, 0),
            media(101, "x\u{e9}.txt", 2, 1, 0, 0),
            media(102, "xe\u{301}.txt", 2, 1, 0, 0),
        ];
        let find = |t: &str| find_file(t, &folders, &names, &files).map(|m| m.id);
        // A path pasted from macOS, decomposed.
        assert_eq!(find(&format!("/{}/an\u{303}o.txt", nfd)).unwrap(), 100);
        assert_eq!(find("an\u{303}o.txt").unwrap(), 100);
        // The very name first; twins otherwise ambiguous.
        assert_eq!(find("xe\u{301}.txt").unwrap(), 102);
        assert_eq!(find("x\u{e9}.txt").unwrap(), 101);
        let mixed = vec![
            media(103, "\u{e1}\u{e1}", 2, 1, 0, 0),
            media(104, "a\u{301}a\u{301}", 2, 1, 0, 0),
        ];
        let err = find_file("a\u{301}\u{e1}", &folders, &names, &mixed).unwrap_err();
        assert!(err.to_string().contains("ambiguous"), "{err}");
    }

    #[test]
    fn test_shown_in_folder_puts_orphans_in_root() {
        let (folders, folder_name, _) = sample_tree();
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 1, "name": "in-docs", "folderid": 2},
                {"id": 2, "name": "no-folder"},
                {"id": 3, "name": "unknown-folder", "folderid": 999}
            ]"#,
        )
        .unwrap();
        let tree = Tree::new(&folders, &folder_name, &media);
        let shown = |folder: u64| -> Vec<u64> { tree.files_in(folder).map(|m| m.id).collect() };
        assert_eq!(shown(2), vec![1]);
        assert_eq!(shown(1), vec![2, 3]);
        assert_eq!(shown(3), Vec::<u64>::new());
    }

    #[test]
    fn test_resolve_item() {
        let (folders, folder_name, media) = sample_tree();
        let kind = |t: &str| match resolve_item(t, &folders, &folder_name, &media) {
            Ok(Item::Folder(id)) => format!("folder {id}"),
            Ok(Item::File(m)) => format!("file {}", m.id),
            Ok(Item::Parts(name, parts)) => format!("parts {} {}", name, parts.len()),
            Err(_) => "error".into(),
        };
        assert_eq!(kind("2"), "folder 2"); // folder ID
        assert_eq!(kind("103"), "file 103"); // file ID
        assert_eq!(kind("/docs"), "folder 2");
        assert_eq!(kind("2024"), "folder 3"); // numeric name, not an ID
        assert_eq!(kind("/docs/a.txt"), "file 100");
        assert_eq!(kind("root.txt"), "file 103");
        assert_eq!(kind("dup.txt"), "error"); // ambiguous
        assert_eq!(kind("/nope"), "error");
    }

    #[test]
    fn test_files_in_parts() {
        let m = |id: u64, name: &str, size: u64| -> crate::api::MediaItem {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": name, "folder": 2, "size": size
            }))
            .unwrap()
        };
        let (folders, folder_name, _) = sample_tree();
        let p = DEFAULT_PART_SIZE;
        let media = vec![
            m(501, "big.iso.001", p),
            m(502, "big.iso.002", p),
            m(503, "big.iso.003", 7),
            m(504, "vol.7z.001", 100),
            m(505, "vol.7z.002", 50),
            m(506, "half.bin.001", p),
            m(507, "own", 5),
            m(508, "own.001", p),
            m(509, "own.002", 3),
        ];
        let refs: Vec<&crate::api::MediaItem> = media[..3].iter().collect();
        assert!(made_by_cli(&refs));
        assert!(made_by_cli(&[&m(501, "x.001", p - 3), &m(502, "x.002", 1)]));
        assert!(!made_by_cli(&[&media[3], &media[4]]));
        assert!(!made_by_cli(&refs[..1]));

        let kind = |t: &str| match resolve_item(t, &folders, &folder_name, &media) {
            Ok(Item::File(m)) => format!("file {}", m.id),
            Ok(Item::Parts(name, parts)) => format!("parts {} {}", name, parts.len()),
            Ok(Item::Folder(id)) => format!("folder {id}"),
            Err(e) => format!("error {}", e),
        };
        // By its own name: all its parts.
        assert_eq!(kind("/docs/big.iso"), "parts big.iso 3");
        assert_eq!(kind("/docs/vol.7z"), "parts vol.7z 2");
        // A CLI part on its own, by path: refused; by ID: fine.
        assert!(kind("/docs/big.iso.002").contains("part 2 of 3 of big.iso"));
        assert_eq!(kind("502"), "file 502");
        // Someone's own volumes, an incomplete set, and parts next to a
        // file of the same name are plain files.
        assert_eq!(kind("/docs/vol.7z.001"), "file 504");
        assert_eq!(kind("/docs/half.bin.001"), "file 506");
        assert_eq!(kind("/docs/own.001"), "file 508");
        assert!(kind("/docs/half.bin").starts_with("error"));

        assert!(name_taken(&media, "big.iso", &[]));
        assert!(!name_taken(&media, "big.iso", &[501, 502, 503]));
        assert!(name_taken(&media, "own", &[507]));
        assert!(!name_taken(&media, "other", &[]));
    }

    #[test]
    fn test_is_root_folder() {
        let (folders, _, _) = sample_tree();
        assert!(is_root_folder(1, &folders));
        assert!(!is_root_folder(2, &folders));
        assert!(!is_root_folder(999, &folders));
    }

    #[test]
    fn test_count_recursive() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 2,
                name: "docs".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 3,
                name: "images".into(),
                parentid: 2,
            },
        ];
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 100, "name": "a.txt", "folderid": 2, "size": 1},
                {"id": 101, "name": "b.txt", "folderid": 3, "size": 2},
                {"id": 102, "name": "c.txt", "folderid": 3, "size": 3}
            ]"#,
        )
        .unwrap();

        // Folder 2 ("docs") contains 1 direct file + 1 subfolder ("images"),
        // which itself contains 2 files.
        assert_eq!(count_recursive(2, &folders, &media), (3, 1));
        // Folder 3 ("images") has no subfolders, just 2 files.
        assert_eq!(count_recursive(3, &folders, &media), (2, 0));
        // Root has no direct files, only the "docs" subtree.
        assert_eq!(count_recursive(1, &folders, &media), (3, 2));
    }

    #[cfg(unix)]
    #[test]
    fn test_walk_dir_and_zip_skip_symlinked_dir_loops() {
        let tmp = std::env::temp_dir().join(format!("o2cli_test_symlink_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub").join("f.txt"), b"x").unwrap();
        std::fs::write(tmp.join("outside.txt"), b"linked").unwrap();
        // Directory link back to an ancestor (would recurse forever) and a
        // file link (should be followed).
        std::os::unix::fs::symlink(&src, src.join("sub").join("loop")).unwrap();
        std::os::unix::fs::symlink(tmp.join("outside.txt"), src.join("link.txt")).unwrap();

        let mut entries: Vec<(PathBuf, bool)> = Vec::new();
        let mut skipped = 0u32;
        walk_dir(&src, &mut entries, &mut skipped).unwrap();
        let mut files: Vec<_> = entries
            .iter()
            .filter(|(_, is_dir)| !is_dir)
            .map(|(p, _)| p.strip_prefix(&src).unwrap().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(files, vec!["link.txt", "sub/f.txt"]);
        assert_eq!(dir_size(&src), 7);

        let zip_path = tmp.join("out.zip");
        zipup::build_zip(&src, &zip_path).unwrap();
        let archive = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap()).unwrap();
        assert_eq!(archive.len(), 2);

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_walk_dir_skips_hidden_files_and_dirs() {
        let tmp = std::env::temp_dir().join(format!("o2cli_test_walk_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join(".hidden")).unwrap();
        std::fs::write(tmp.join(".hidden").join("inner.txt"), b"secret").unwrap();
        std::fs::write(tmp.join("visible.txt"), b"public").unwrap();
        std::fs::write(tmp.join(".dotfile"), b"nope").unwrap();

        let mut entries: Vec<(PathBuf, bool)> = Vec::new();
        let mut skipped = 0u32;
        walk_dir(&tmp, &mut entries, &mut skipped).unwrap();

        let files: Vec<_> = entries
            .iter()
            .filter(|(_, is_dir)| !is_dir)
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();

        assert_eq!(files, vec!["visible.txt".to_string()]);
        assert_eq!(skipped, 2); // .hidden/ dir and .dotfile

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_walk_dir_skips_system_files() {
        let tmp = std::env::temp_dir().join(format!("o2cli_test_walk_sys_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("$RECYCLE.BIN")).unwrap();
        std::fs::write(tmp.join("Thumbs.db"), b"x").unwrap();
        std::fs::write(tmp.join("desktop.ini"), b"x").unwrap();
        std::fs::write(tmp.join("photo.jpg"), b"x").unwrap();

        let mut entries: Vec<(PathBuf, bool)> = Vec::new();
        let mut skipped = 0u32;
        walk_dir(&tmp, &mut entries, &mut skipped).unwrap();
        let files: Vec<_> = entries
            .iter()
            .filter(|(_, is_dir)| !is_dir)
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, vec!["photo.jpg".to_string()]);
        assert_eq!(skipped, 3);

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_upload_pieces() {
        let pieces = |name: &str, size, part| upload_pieces(name, size, part).unwrap();
        assert_eq!(pieces("a.iso", 10, 10), vec![("a.iso".into(), 0, 10)]);
        assert_eq!(pieces("empty", 0, 10), vec![("empty".into(), 0, 0)]);
        assert_eq!(
            pieces("a.iso", 25, 10),
            vec![
                ("a.iso.001".into(), 0, 10),
                ("a.iso.002".into(), 10, 10),
                ("a.iso.003".into(), 20, 5),
            ]
        );
        // An exact multiple gets smaller parts, so the last one is
        // still smaller than the others.
        assert_eq!(
            pieces("a.iso", 20, 10),
            vec![
                ("a.iso.001".into(), 0, 9),
                ("a.iso.002".into(), 9, 9),
                ("a.iso.003".into(), 18, 2),
            ]
        );
        for size in 11..400u64 {
            let p = pieces("f", size, 10);
            let (last, rest) = p.split_last().unwrap();
            assert!(rest.iter().all(|x| x.2 == p[0].2 && last.2 < x.2), "{size}");
            assert_eq!(p.iter().map(|x| x.2).sum::<u64>(), size);
        }
        // Too many parts is refused before building them.
        assert!(upload_pieces("huge", u64::MAX, 2).is_err());
    }

    #[test]
    fn test_part_number() {
        assert_eq!(part_number("big.iso", "big.iso.001"), Some(1));
        assert_eq!(part_number("big.iso", "big.iso.120"), Some(120));
        assert_eq!(part_number("big.iso", "big.iso.000"), None);
        assert_eq!(part_number("big.iso", "big.iso.0001"), None);
        assert_eq!(part_number("big.iso", "big.iso.txt"), None);
        assert_eq!(part_number("big.iso", "big.isox001"), None);
        assert_eq!(part_number("big.iso", "other.iso.001"), None);
    }

    #[test]
    fn test_part_names_within_limit() {
        let ok = "a".repeat(250);
        assert!(upload_pieces(&ok, 250, 100).is_ok());
        let long = "a".repeat(253); // fine whole, 257 bytes as `name.001`
        assert!(upload_pieces(&long, 50, 100).is_ok());
        let err = upload_pieces(&long, 250, 100).unwrap_err().to_string();
        assert!(err.contains("goes up in parts"), "{err}");
    }

    #[test]
    fn test_plain_path() {
        let p = |s: &str| plain_path(PathBuf::from(s)).display().to_string();
        assert_eq!(p(r"\\?\C:\Users\a\x.bin"), r"C:\Users\a\x.bin");
        assert_eq!(p(r"\\?\UNC\server\share\x"), r"\\server\share\x");
        assert_eq!(p("/home/a/x.bin"), "/home/a/x.bin");
    }

    #[test]
    fn test_aside_name() {
        assert_eq!(
            aside_name("nota.txt", 7).as_deref(),
            Some("nota.o2-replacing-7.txt")
        );
        assert_eq!(
            aside_name("big.iso.002", 9).as_deref(),
            Some("big.iso.o2-replacing-9.002")
        );
        assert_eq!(
            aside_name("README", 3).as_deref(),
            Some("README~o2-replacing-3")
        );
        assert_eq!(
            aside_name(".bashrc", 3).as_deref(),
            Some(".bashrc~o2-replacing-3")
        );
        // Too long with the mark: none (the upload goes beside it instead).
        assert_eq!(
            aside_name(&format!("{}.jpg", "a".repeat(245)), 123456789),
            None
        );
    }

    #[test]
    fn test_existing_parts_index() {
        let mut existing = ExistingFiles::new();
        existing.add(1, "f.002".into(), 10, 2);
        existing.add(1, "f.001".into(), 10, 1);
        existing.add(1, "f.txt".into(), 3, 3);
        existing.add(1, "f.0001".into(), 3, 4);
        existing.add(2, "f.003".into(), 10, 5);
        let parts: Vec<(usize, u64)> = existing
            .parts_of(1, "f")
            .into_iter()
            .map(|(n, found)| (n, found[0].1))
            .collect();
        assert_eq!(parts, [(1, 1), (2, 2)]);
        assert!(existing.parts_of(1, "g").is_empty());
        assert_eq!(split_part_name("a.b.010"), Some(("a.b", 10)));
        assert_eq!(split_part_name(".001"), None);
        assert_eq!(split_part_name("001"), None);
        assert_eq!(duplicate_name("a.txt"), "a (1).txt");
        assert_eq!(duplicate_name("README"), "README (1)");
        assert_eq!(duplicate_name(".bashrc"), ".bashrc (1)");
    }

    #[test]
    fn test_check_existing_parts() {
        let pieces = upload_pieces("f", 25, 10).unwrap(); // 10, 10, 5
        let mut existing = ExistingFiles::new();
        // Nothing there: fine either way.
        assert!(check_existing_parts("f", &pieces, 1, &existing, false, None).is_ok());
        existing.insert((1, "f.001".into()), vec![(10, 100)]);
        existing.insert((2, "f.002".into()), vec![(10, 200)]); // other folder
                                                               // A part there without --skip-existing: refused.
        assert!(check_existing_parts("f", &pieces, 1, &existing, false, None).is_err());
        // Resuming the same file: fine.
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, None).is_ok());
        // A part this file wouldn't upload, or of another size: refused.
        existing.insert((1, "f.004".into()), vec![(1, 400)]);
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, None).is_err());
        existing.remove(&(1, "f.004".into()));
        existing.insert((1, "f.003".into()), vec![(7, 300)]);
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, None).is_err());
        existing.remove(&(1, "f.003".into()));
        // Of the right size but another date: a part of an earlier
        // version, never joined with this one's.
        let t = 1_700_000_000_000;
        existing.dates.insert(100, t);
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, Some(t)).is_ok());
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, Some(t + 1500)).is_ok());
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, Some(t + 60_000)).is_err());
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, Some(t - 60_000)).is_err());
    }

    #[test]
    fn test_file_parts() {
        let parse =
            |json: &str| -> Vec<crate::api::MediaItem> { serde_json::from_str(json).unwrap() };
        let ids = |media: &[crate::api::MediaItem]| -> Result<Vec<u64>, O2Error> {
            let first = media
                .iter()
                .find(|m| m.name.as_deref() == Some("big.iso.001"))
                .unwrap();
            Ok(file_parts(first, "big.iso", media)?
                .iter()
                .map(|m| m.id)
                .collect())
        };

        // In order, from this folder only, other names ignored.
        let media = parse(
            r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 3, "name": "big.iso.003", "folderid": 2, "size": 5},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 10},
                {"id": 9, "name": "big.iso.004", "folderid": 5, "size": 10},
                {"id": 7, "name": "big.iso.0001", "folderid": 2, "size": 10},
                {"id": 8, "name": "big.iso.txt", "folderid": 2, "size": 10}
            ]"#,
        );
        assert_eq!(ids(&media).unwrap(), vec![1, 2, 3]);

        let err = |json: &str| ids(&parse(json)).unwrap_err().to_string();
        // A gap.
        let e = err(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 3, "name": "big.iso.003", "folderid": 2, "size": 5}
            ]"#);
        assert!(e.contains("big.iso.002 is missing"), "{e}");
        // The last parts missing: the last one found is full size.
        let e = err(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 10}
            ]"#);
        assert!(e.contains("after big.iso.002 are missing"), "{e}");
        // A part from another upload.
        let e = err(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 8},
                {"id": 3, "name": "big.iso.003", "folderid": 2, "size": 5}
            ]"#);
        assert!(e.contains("big.iso.002 isn't the same size"), "{e}");
        // Sizes unknown: can't tell it is complete.
        let e = err(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2},
                {"id": 2, "name": "big.iso.002", "folderid": 2}
            ]"#);
        assert!(e.contains("are missing"), "{e}");

        // Two parts with the same number: refuse to guess.
        let media = parse(
            r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 5},
                {"id": 4, "name": "big.iso.002", "folderid": 2, "size": 5}
            ]"#,
        );
        assert!(matches!(ids(&media), Err(O2Error::Ambiguous(_))));
        let e = ids(&media).unwrap_err().to_string();
        assert!(e.contains("(IDs 2, 4)") && e.contains("o2cloud rm"), "{e}");
        // Reading the file: copies of one part with the same size and
        // date are taken once, the oldest; of another date, still refused.
        let read = |json: &str| -> Result<Vec<u64>, O2Error> {
            let media = parse(json);
            let first = media
                .iter()
                .find(|m| m.name.as_deref() == Some("big.iso.001"))
                .unwrap();
            Ok(file_parts_to_read(first, "big.iso", &media)?
                .iter()
                .map(|m| m.id)
                .collect())
        };
        assert_eq!(
            read(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10, "modificationdate": 5000},
                {"id": 6, "name": "big.iso.001", "folderid": 2, "size": 10, "modificationdate": 5000},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 5, "modificationdate": 5000}
            ]"#)
            .unwrap(),
            vec![1, 2]
        );
        assert!(matches!(
            read(
                r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10, "modificationdate": 5000},
                {"id": 6, "name": "big.iso.001", "folderid": 2, "size": 10, "modificationdate": 9000},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 5, "modificationdate": 5000}
            ]"#
            ),
            Err(O2Error::Ambiguous(_))
        ));
    }

    fn list_opts() -> ListOptions {
        ListOptions {
            all: false,
            tree: false,
            folder_only: false,
            no_folder: false,
            sort: SortKey::Name,
            reverse: false,
            long: false,
            pattern: None,
            limit: None,
            json: false,
        }
    }

    #[test]
    fn test_glob_match() {
        assert!(glob_match("*.heic", "IMG_0616.HEIC"));
        assert!(glob_match("IMG_06??.*", "img_0616.heic"));
        assert!(glob_match("*", ""));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(glob_match("exact.txt", "Exact.TXT"));
        assert!(!glob_match("*.heic", "IMG_0616.jpg"));
        assert!(!glob_match("IMG_06?.HEIC", "IMG_0616.HEIC"));
        assert!(!glob_match("a*b", "a"));
    }

    #[test]
    fn test_select_files_sort_filter_limit() {
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 1, "name": "b.jpg", "size": 30, "date": 5000, "creationdate": 1000},
                {"id": 2, "name": "A.jpg", "size": 10, "date": 2000},
                {"id": 3, "name": "c.mov", "size": 20, "date": 3000}
            ]"#,
        )
        .unwrap();
        let ids = |files: &[&crate::api::MediaItem]| files.iter().map(|m| m.id).collect::<Vec<_>>();

        // Name sort is case-insensitive
        let (files, total, size) = select_files(media.iter(), &list_opts());
        assert_eq!(ids(&files), [2, 1, 3]);
        assert_eq!((total, size), (3, 60));

        let opts = ListOptions {
            sort: SortKey::Size,
            reverse: true,
            ..list_opts()
        };
        assert_eq!(ids(&select_files(media.iter(), &opts).0), [1, 3, 2]);

        // Date prefers creationdate over the upload date
        let opts = ListOptions {
            sort: SortKey::Date,
            ..list_opts()
        };
        assert_eq!(ids(&select_files(media.iter(), &opts).0), [1, 2, 3]);

        // The totals count every match, not just the ones within the limit
        let opts = ListOptions {
            pattern: Some("*.jpg".into()),
            limit: Some(1),
            ..list_opts()
        };
        let (files, total, size) = select_files(media.iter(), &opts);
        assert_eq!(ids(&files), [2]);
        assert_eq!((total, size), (2, 40));
    }

    #[test]
    fn test_sort_by_added() {
        // 1 was added first but renamed last (its `date` moved on); 4 was
        // listed before O2 Cloud said when it was added.
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 1, "name": "a.jpg", "date": 9000, "uploaded": 1000, "creationdate": 500},
                {"id": 2, "name": "b.jpg", "date": 2000, "uploaded": 2000, "creationdate": 100},
                {"id": 3, "name": "c.jpg", "date": 3000, "uploaded": 3000, "creationdate": 900},
                {"id": 4, "name": "d.jpg", "date": 2500}
            ]"#,
        )
        .unwrap();
        let ids = |files: &[&crate::api::MediaItem]| files.iter().map(|m| m.id).collect::<Vec<_>>();
        let added = ListOptions {
            sort: SortKey::Added,
            ..list_opts()
        };
        assert_eq!(ids(&select_files(media.iter(), &added).0), [1, 2, 4, 3]);
        // Newest first, and the limit keeps the newest.
        let newest = ListOptions {
            reverse: true,
            limit: Some(2),
            ..added.clone()
        };
        assert_eq!(ids(&select_files(media.iter(), &newest).0), [3, 4]);
        // `-s date` still goes by when it was taken or created.
        let by_date = ListOptions {
            sort: SortKey::Date,
            ..list_opts()
        };
        assert_eq!(ids(&select_files(media.iter(), &by_date).0), [2, 1, 3, 4]);

        // `-l` shows the date sorted on.
        assert_eq!(shown_date(&media[0], &added), Some(1000));
        assert_eq!(shown_date(&media[0], &by_date), Some(500));
        assert_eq!(shown_date(&media[0], &list_opts()), Some(500));
        assert_eq!(shown_date(&media[3], &added), None);

        // JSON has both.
        let v = file_json(&media[0], None);
        assert_eq!(v["date"], "1970-01-01T00:00:00Z");
        assert_eq!(v["added"], "1970-01-01T00:00:01Z");
        // Not said by O2 Cloud: null, not the last change.
        assert!(file_json(&media[3], None)["added"].is_null());
        let none: crate::api::MediaItem = serde_json::from_str(r#"{"id": 5}"#).unwrap();
        assert!(file_json(&none, None)["added"].is_null());
    }

    #[test]
    fn test_change_line() {
        let up = |ids: Vec<u64>, parts: usize, skipped: usize, empty: bool| Uploaded {
            ids,
            parts,
            skipped,
            empty,
            sent: Vec::new(),
            trashed: Vec::new(),
            duplicates: Vec::new(),
        };
        let line = |o: Result<FileOutcome, O2Error>| change_line(&o, "sub/a.txt");
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1], 0, 0, false)))).as_deref(),
            Some("  + sub/a.txt")
        );
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1, 2, 3], 3, 0, false)))).as_deref(),
            Some("  + sub/a.txt (3 parts)")
        );
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1, 2, 3], 3, 2, false)))).as_deref(),
            Some("  + sub/a.txt (resumed: 1 of 3 parts sent)")
        );
        assert_eq!(
            line(Ok(FileOutcome::Updated(up(vec![7], 0, 0, false), vec![1]))).as_deref(),
            Some("  ↻ sub/a.txt")
        );
        assert_eq!(
            line(Ok(FileOutcome::Updated(
                up(vec![7, 8], 2, 0, false),
                vec![1]
            )))
            .as_deref(),
            Some("  ↻ sub/a.txt (2 parts)")
        );
        // Nothing for what didn't change in the cloud.
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1], 0, 1, false)))),
            None
        );
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1, 2], 2, 2, false)))),
            None
        );
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![], 0, 0, true)))),
            None
        );
        assert_eq!(line(Ok(FileOutcome::Older(vec![1]))), None);
        assert_eq!(line(Ok(FileOutcome::Differs(vec![1], false))), None);
        assert_eq!(
            line(Ok(FileOutcome::Conflict(vec![1], false, 3, None))),
            None
        );
        assert_eq!(line(Err(O2Error::api("x"))), None);
    }

    #[test]
    fn test_folder_totals_and_subtree() {
        let (mut folders, _, _) = sample_tree();
        folders.push(crate::api::FolderEntry {
            id: 4,
            name: "deep".into(),
            parentid: 2,
        });
        let folder_name: HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 100, "name": "a.txt", "folderid": 2, "size": 5},
                {"id": 101, "name": "b.txt", "folderid": 4, "size": 7},
                {"id": 102, "name": "c.txt", "folderid": 3, "size": 1},
                {"id": 103, "name": "lost.txt", "folderid": 999, "size": 2}
            ]"#,
        )
        .unwrap();

        let tree = Tree::new(&folders, &folder_name, &media);
        assert_eq!(tree.totals(2), (2, 12));
        assert_eq!(tree.totals(4), (1, 7));
        // The root counts everything, including files whose folder is unknown
        assert_eq!(tree.totals(1), (4, 15));
        let under = |folder: u64| -> Vec<u64> { tree.files_under(folder).map(|m| m.id).collect() };
        assert_eq!(under(2), [100, 101]);
        assert_eq!(under(1), [100, 101, 102, 103]);
        assert_eq!(tree.path(4), "/docs/deep");
    }

    #[test]
    fn test_format_dates() {
        assert_eq!(format_date(Some(1705314645000)), "2024-01-15 10:30");
        assert_eq!(format_date_iso(Some(1705314645000)), "2024-01-15T10:30:45Z");
        assert_eq!(format_date_iso(None), serde_json::Value::Null);
    }

    #[test]
    fn test_validate_name() {
        assert_eq!(validate_name("  notes.pdf ").unwrap(), "notes.pdf");
        assert_eq!(validate_name("Fotos 2024").unwrap(), "Fotos 2024");
        for bad in ["", "   ", ".", "..", "a/b", "/x"] {
            assert!(validate_name(bad).is_err(), "{:?} should be rejected", bad);
        }
    }

    #[test]
    fn test_parse_storage_space() {
        let body: crate::api::StorageSpace = serde_json::from_str(
            r#"{"quota":10995116277760,"softdeleted":5011,"free":10982145637694,
                "used":12970640066,"nolimit":false,"individual":{"used":1,"softdeleted":2}}"#,
        )
        .unwrap();
        assert_eq!(body.quota, 10995116277760);
        assert_eq!(body.used, 12970640066);
        assert_eq!(body.softdeleted, 5011);
        assert!(!body.nolimit);
    }

    #[test]
    fn test_mirror_into_target() {
        let d = Path::new("/mnt/share");
        // A root (drive, network share) into a named folder: allowed.
        assert!(mirror_into_target(d, true, false).is_ok());
        // Never into the account's root, however it was given.
        let e = mirror_into_target(d, true, true).unwrap_err();
        assert!(e.contains("can't be the account's root"), "{e}");
        // A path that couldn't be resolved isn't taken for a root.
        let e = mirror_into_target(d, false, false).unwrap_err();
        assert!(e.contains("couldn't tell the name"), "{e}");
        // Which paths have no name of their own: the roots.
        assert_eq!(Path::new("/").file_name(), None);
        #[cfg(windows)]
        {
            assert_eq!(Path::new(r"\\?\UNC\Synology\Duplicati").file_name(), None);
            assert_eq!(Path::new(r"\\Synology\Duplicati\").file_name(), None);
            assert_eq!(Path::new(r"D:\").file_name(), None);
            assert!(Path::new(r"\\Synology\Duplicati\sub").file_name().is_some());
        }
    }

    #[test]
    fn test_mirror_limit_floor() {
        let file = |id| mirror::Deletion {
            path: format!("f{id}"),
            id,
            is_folder: false,
            files: 1,
            folders: 0,
        };
        // 3 of 4 files: under the 20-item floor of a named folder, but
        // over half of the folder a root is mirrored into.
        let plan = mirror::Plan {
            deletions: (1..=3).map(file).collect(),
            kept: Vec::new(),
            kept_renamed: Vec::new(),
            cloud_files: 4,
        };
        assert_eq!(mirror_limit(&plan, 1000, false, 20), None);
        assert!(mirror_limit(&plan, 1000, false, 0).is_some());
        // --delete-max lifts the half rule, not the count.
        assert_eq!(mirror_limit(&plan, 1000, true, 0), None);
        assert!(mirror_limit(&plan, 2, true, 0).is_some());
    }

    #[test]
    fn test_parts_there_twice() {
        let opts = |update| UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            update,
            dry_run: false,
            on_conflict: OnConflict::Skip,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let t = 1_600_000_000_000u64;
        let pieces = upload_pieces("big", 250, 100).unwrap(); // 100, 100, 50
        let none = HashSet::new();
        // Part 1 twice (same size and date), part 2 there: resumed with
        // the oldest copy; the other is extra.
        let mut existing = ExistingFiles::new();
        existing.insert((1, "big.001".into()), vec![(100, 12), (100, 11)]);
        existing.insert((1, "big.002".into()), vec![(100, 21)]);
        for id in [11, 12, 21] {
            existing.dates.insert(id, t);
        }
        let mdates: HashMap<u64, u64> = [(11, t), (12, t), (21, t)].into_iter().collect();
        let d = |existing: &ExistingFiles, update| {
            decide(
                "big",
                250,
                t,
                Some(1),
                existing,
                &mdates,
                &none,
                &opts(update),
            )
        };
        assert!(check_existing_parts("big", &pieces, 1, &existing, true, Some(t)).is_ok());
        assert_eq!(d(&existing, false), Decision::Resume);
        // With --update too: before, every part was trashed and the
        // whole file sent again.
        assert_eq!(d(&existing, true), Decision::Resume);
        assert_eq!(extra_part_copies("big", &pieces, 1, &existing), vec![12]);
        assert!(!parts_complete("big", &pieces, 1, &existing));
        // Complete, with part 1 twice: up already, also with --update.
        existing.insert((1, "big.003".into()), vec![(50, 31)]);
        existing.dates.insert(31, t);
        let mdates_all: HashMap<u64, u64> =
            [(11, t), (12, t), (21, t), (31, t)].into_iter().collect();
        assert!(parts_complete("big", &pieces, 1, &existing));
        for update in [false, true] {
            assert_eq!(
                decide(
                    "big",
                    250,
                    t,
                    Some(1),
                    &existing,
                    &mdates_all,
                    &none,
                    &opts(update)
                ),
                Decision::Unchanged
            );
        }
        // A copy of another date: not the same part. The error names it
        // and the IDs.
        existing.insert((1, "big.003".into()), vec![]);
        existing.remove(&(1, "big.003".into()));
        existing.dates.insert(12, t + 60_000);
        let e = check_existing_parts("big", &pieces, 1, &existing, true, Some(t)).unwrap_err();
        assert!(
            e.to_string()
                .contains("big.001 is in this folder 2 times (IDs 12, 11)"),
            "{e}"
        );
        assert_eq!(e.exit_code(), 5);
        // …and one of another size too.
        existing.dates.insert(12, t);
        existing.insert((1, "big.001".into()), vec![(100, 11), (90, 12)]);
        assert!(check_existing_parts("big", &pieces, 1, &existing, true, Some(t)).is_err());
        assert!(extra_part_copies("big", &pieces, 1, &existing).is_empty());
    }

    #[test]
    fn test_repeated_part_says_its_ids() {
        // `.001` twice, the copies a minute apart: not resumable, and said
        // with the part and the IDs, not as "another size" (#69).
        let opts = UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            update: false,
            dry_run: false,
            on_conflict: OnConflict::Fail,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let t = 1_600_000_000_000u64;
        let mut existing = ExistingFiles::new();
        existing.insert((1, "big.001".into()), vec![(100, 11), (100, 12)]);
        existing.insert((1, "big.002".into()), vec![(100, 21)]);
        for (id, d) in [(11, t), (12, t + 60_000), (21, t)] {
            existing.dates.insert(id, d);
        }
        let mdates: HashMap<u64, u64> = [(11, t), (12, t + 60_000), (21, t)].into_iter().collect();
        let decision = decide(
            "big",
            250,
            t,
            Some(1),
            &existing,
            &mdates,
            &HashSet::new(),
            &opts,
        );
        assert!(matches!(decision, Decision::Differs { .. }), "{decision:?}");
        let m = repeated_parts_problem("big", 250, t, 1, &existing, &opts).unwrap();
        assert!(
            m.contains("big.001 is in this folder 2 times (IDs 11, 12)"),
            "{m}"
        );
        // Copies that agree: resumable, nothing to say.
        existing.dates.insert(12, t);
        assert_eq!(
            repeated_parts_problem("big", 250, t, 1, &existing, &opts),
            None
        );
        // A plain other version (no part twice): the usual conflict.
        let mut plain = ExistingFiles::new();
        plain.insert((1, "big.001".into()), vec![(90, 11)]);
        assert_eq!(
            repeated_parts_problem("big", 250, t, 1, &plain, &opts),
            None
        );
    }

    #[test]
    fn test_extra_file_copies() {
        // #70: one file there 3 times under its name, all alike.
        let parse =
            |json: &str| -> Vec<crate::api::MediaItem> { serde_json::from_str(json).unwrap() };
        let item = |id: u64, size: u64, date: Option<u64>, created: u64| {
            let date = date.map_or("null".to_string(), |d| d.to_string());
            format!(
                r#"{{"id": {id}, "name": "a.jpeg", "folderid": 1, "size": {size},
                    "modificationdate": {date}, "creationdate": {created}}}"#
            )
        };
        let list = |items: &[String]| parse(&format!("[{}]", items.join(",")));
        let t = 1_600_000_000_000u64;
        let alike = list(&[
            item(13, 9, Some(t), 7),
            item(11, 9, Some(t), 7),
            item(12, 9, Some(t), 7),
        ]);
        let extra = |media: &[crate::api::MediaItem], size: u64, local: Option<u64>| {
            extra_file_copies("a.jpeg", 1, size, local, &existing_files(media))
        };
        assert_eq!(extra(&alike, 9, Some(t)), vec![12, 13]);
        // Within the date window; the local name as O2 Cloud keeps it.
        assert_eq!(extra(&alike, 9, Some(t + MODIFY_WINDOW_MS)), vec![12, 13]);
        assert_eq!(
            extra_file_copies("\"a.jpeg\"", 1, 9, Some(t), &existing_files(&alike)),
            Vec::<u64>::new()
        );
        // None when anything differs: the local size or date, a copy's
        // size or date, a date missing; nor with one copy, or another folder.
        assert!(extra(&alike, 10, Some(t)).is_empty());
        assert!(extra(&alike, 9, Some(t + MODIFY_WINDOW_MS + 1)).is_empty());
        assert!(extra(&alike, 9, None).is_empty());
        let sized = list(&[item(11, 9, Some(t), 7), item(12, 8, Some(t), 7)]);
        assert!(extra(&sized, 9, Some(t)).is_empty());
        let dated = list(&[item(11, 9, Some(t), 7), item(12, 9, Some(t + 1000), 7)]);
        assert!(extra(&dated, 9, Some(t)).is_empty());
        let undated = list(&[item(11, 9, None, 7), item(12, 9, None, 7)]);
        assert!(extra(&undated, 9, Some(t)).is_empty());
        let half = list(&[item(11, 9, Some(t), 7), item(12, 9, None, 7)]);
        assert!(extra(&half, 9, Some(t)).is_empty());
        assert!(extra(&list(&[item(11, 9, Some(t), 7)]), 9, Some(t)).is_empty());
        assert!(extra_file_copies("a.jpeg", 2, 9, Some(t), &existing_files(&alike)).is_empty());

        // Confirmed on a fresh listing: still alike, kept one listed, same
        // creation date.
        let confirm = |media: &[crate::api::MediaItem], extra: &[u64]| {
            confirm_extra_file_copies("a.jpeg", 1, 9, Some(t), extra, media)
        };
        assert_eq!(confirm(&alike, &[12, 13]), (vec![12, 13], vec![12, 13]));
        // Only those the cache had as extra.
        assert_eq!(confirm(&alike, &[13]), (vec![13], vec![13]));
        // Another creation date on one: none (they may not be one file).
        let created = list(&[
            item(11, 9, Some(t), 7),
            item(12, 9, Some(t), 8),
            item(13, 9, Some(t), 7),
        ]);
        assert_eq!(confirm(&created, &[12, 13]), (vec![], vec![12, 13]));
        // No creation date: none either.
        let uncreated: Vec<crate::api::MediaItem> = alike
            .iter()
            .cloned()
            .map(|mut m| {
                m.creationdate = None;
                m
            })
            .collect();
        assert_eq!(confirm(&uncreated, &[12, 13]), (vec![], vec![12, 13]));
        // Not listed yet.
        let lagging = list(&[item(11, 9, Some(t), 7)]);
        assert_eq!(confirm(&lagging, &[12, 13]), (vec![], vec![]));
        // The kept one gone (trashed on the web): the next oldest isn't
        // taken for an extra one.
        let kept_gone = list(&[item(12, 9, Some(t), 7), item(13, 9, Some(t), 7)]);
        assert_eq!(confirm(&kept_gone, &[12, 13]), (vec![13], vec![12, 13]));
        let alone = list(&[item(12, 9, Some(t), 7)]);
        assert_eq!(confirm(&alone, &[12]), (vec![], vec![12]));
        // Changed meanwhile: none.
        assert_eq!(confirm(&dated, &[12]), (vec![], vec![12]));
    }

    #[test]
    fn test_confirm_extra_copies() {
        let pieces = upload_pieces("big", 250, 100).unwrap();
        let parse =
            |json: &str| -> Vec<crate::api::MediaItem> { serde_json::from_str(json).unwrap() };
        // Both listed, same size and date: the extra one goes.
        let both = parse(
            r#"[
            {"id": 11, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 12, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 21, "name": "big.002", "folderid": 1, "size": 100, "modificationdate": 5000}
        ]"#,
        );
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &both),
            (vec![12], vec![12])
        );
        // Listed with another date: not confirmed, but listed (said apart).
        let dated = parse(
            r#"[
            {"id": 11, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 12, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 7000}
        ]"#,
        );
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &dated),
            (vec![], vec![12])
        );
        // Not listed yet (the listing lags): nothing.
        let lagging = parse(r#"[{"id": 21, "name": "big.002", "folderid": 1, "size": 100}]"#);
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &lagging),
            (vec![], vec![])
        );
        // The kept copy gone already (trashed on the web): the other is
        // the only one now, never trashed.
        let alone = parse(
            r#"[{"id": 12, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000}]"#,
        );
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &alone).0,
            Vec::<u64>::new()
        );
        // Only IDs the cache had as extra: a third copy listed now isn't
        // trashed on its own say-so.
        let three = parse(
            r#"[
            {"id": 11, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 12, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 13, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000}
        ]"#,
        );
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &three).0,
            vec![12]
        );
    }

    #[test]
    fn test_first_part_copies() {
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
            {"id": 9, "name": "big.001", "folderid": 5, "size": 10, "modificationdate": 1},
            {"id": 7, "name": "big.001", "folderid": 5, "size": 10, "modificationdate": 1},
            {"id": 3, "name": "other.001", "folderid": 6, "size": 10, "modificationdate": 1},
            {"id": 4, "name": "other.001", "folderid": 5, "size": 10, "modificationdate": 1},
            {"id": 8, "name": "odd.001", "folderid": 5, "size": 10, "modificationdate": 1},
            {"id": 2, "name": "odd.001", "folderid": 5, "size": 10, "modificationdate": 2}
        ]"#,
        )
        .unwrap();
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 5,
                name: "dir".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 6,
                name: "else".into(),
                parentid: 1,
            },
        ];
        let names: HashMap<u64, String> = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let id = |t: &str| first_part_copies(t, &folders, &names, &media).map(|m| m.id);
        // By path and by bare name: the oldest copy.
        assert_eq!(id("/dir/big"), Some(7));
        assert_eq!(id("big"), Some(7));
        // A bare name in two folders: ambiguous; by path, the one there.
        assert_eq!(id("other"), None);
        assert_eq!(id("/else/other"), Some(3));
        // Copies of different dates: not copies of one part.
        assert_eq!(id("odd"), None);
        assert_eq!(id("/dir/nothing"), None);
    }

    #[test]
    fn test_target_holds_its_copy() {
        let local = Path::new("/share");
        let entries = vec![
            (PathBuf::from("/share"), true),
            (PathBuf::from("/share/Fotos"), true),
            (PathBuf::from("/share/Fotos/a.jpg"), false),
            (PathBuf::from("/share/notas 😀.txt"), false),
        ];
        let folder = |id, name: &str| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid: 5,
        };
        let file = |name: &str| mirror::CloudFile {
            id: 1,
            folder: 5,
            name: name.into(),
        };
        // Empty target: fine (the first run).
        assert!(target_holds_its_copy(local, &entries, 5, &[], &[]));
        // Its copy there (case and emoji as O2 keeps them): fine.
        assert!(target_holds_its_copy(
            local,
            &entries,
            5,
            &[folder(6, "fotos")],
            &[]
        ));
        assert!(target_holds_its_copy(
            local,
            &entries,
            5,
            &[],
            &[file("notas .txt")]
        ));
        // Something else entirely: the wrong folder.
        assert!(!target_holds_its_copy(
            local,
            &entries,
            5,
            &[folder(6, "Facturas")],
            &[file("x.pdf")]
        ));
    }

    // Names with quotes or a final dot can't be made on Windows.
    #[cfg(unix)]
    #[test]
    fn test_fix_names() {
        let tmp = std::env::temp_dir().join(format!("o2-fix-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let top = tmp.join("backup");
        let mk = |rel: &str, body: &[u8]| {
            let p = top.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, body).unwrap();
        };
        mk("\"q1.txt\"", b"a");
        mk("q13.", b"b");
        mk("s10...", b"c");
        mk("\"d1\"/\"inner.txt\"", b"d");
        mk("\"a.jpg\"", b"\x89PNG\r\n\x1a\nrest");
        // Two would be b.txt; c.txt is taken; l.txt is a dangling link.
        mk("'b.txt'", b"e");
        mk("\"b.txt\"", b"f");
        mk("\"c.txt\"", b"g");
        mk("c.txt", b"h");
        mk("\"l.txt\"", b"i");
        #[cfg(unix)]
        std::os::unix::fs::symlink(tmp.join("nowhere"), top.join("l.txt")).unwrap();
        // Empty, or hidden once renamed.
        mk("\"\"", b"j");
        mk("\".env\"", b"k");
        mk("\"Thumbs.db\"", b"m");
        mk("plain.txt", b"l");
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
        std::fs::File::options()
            .write(true)
            .open(top.join("\"q1.txt\""))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let walk = || {
            let mut entries = Vec::new();
            walk_dir(&top, &mut entries, &mut 0).unwrap();
            entries
        };
        let given = vec![top.clone()];
        let names = |dir: &Path| -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        let before = names(&top);

        // Listed: nothing renamed, what it would do said.
        let listed = fix_names(&walk(), &given, false);
        assert_eq!(names(&top), before);
        assert_eq!((listed.renamed, listed.failed), (0, 0));
        let fixed = |r: &NameFixes, fixed: bool| -> Vec<String> {
            let mut v: Vec<String> = r
                .results
                .iter()
                .filter(|e| e["fixed"] == fixed)
                .map(|e| {
                    let p = PathBuf::from(e["path"].as_str().unwrap());
                    p.strip_prefix(&top).unwrap().to_string_lossy().into_owned()
                })
                .collect();
            v.sort();
            v
        };

        let applied = fix_names(&walk(), &given, true);
        assert_eq!(listed.found, applied.found);
        assert_eq!(
            fixed(&applied, true),
            vec![
                "\"a.jpg\"",
                "\"d1\"",
                "\"d1\"/\"inner.txt\"",
                "\"q1.txt\"",
                "q13.",
                "s10..."
            ]
        );
        let mut refused = vec![
            "\"\"",
            "\".env\"",
            "\"Thumbs.db\"",
            "\"b.txt\"",
            "\"c.txt\"",
            "'b.txt'",
        ];
        if cfg!(unix) {
            refused.push("\"l.txt\"");
            refused.sort();
        }
        assert_eq!(fixed(&applied, false), refused);
        assert_eq!(applied.failed, refused.len());
        let mut want: Vec<&str> = vec![
            "\"\"",
            "\".env\"",
            "\"Thumbs.db\"",
            "\"b.txt\"",
            "\"c.txt\"",
            "\"l.txt\"",
            "'b.txt'",
            "a.png",
            "c.txt",
            "d1",
            "plain.txt",
            "q1.txt",
            "q13",
            "s10",
        ];
        if cfg!(unix) {
            want.push("l.txt");
        }
        want.sort();
        assert_eq!(names(&top), want);
        // The one inside the renamed folder too, and dates kept.
        assert_eq!(names(&top.join("d1")), vec!["inner.txt"]);
        let a = applied
            .results
            .iter()
            .find(|e| e["path"].as_str().unwrap().ends_with("\"a.jpg\""))
            .unwrap();
        assert_eq!(
            (a["is"].as_str(), a["stored_as"].as_str()),
            (Some("PNG"), Some("a.jpg"))
        );
        assert_eq!(
            std::fs::metadata(top.join("q1.txt"))
                .unwrap()
                .modified()
                .unwrap(),
            old
        );
        // Done: nothing left to rename but what was refused.
        let again = fix_names(&walk(), &given, true);
        assert_eq!((again.renamed, again.found), (0, refused.len()));

        // What it is given is only said.
        let quoted = tmp.join("\"given.txt\"");
        std::fs::write(&quoted, b"x").unwrap();
        let r = fix_names(
            &[(quoted.clone(), false)],
            std::slice::from_ref(&quoted),
            true,
        );
        assert_eq!((r.renamed, r.failed), (0, 1));
        // Listed, it isn't a failure.
        let r = fix_names(
            &[(quoted.clone(), false)],
            std::slice::from_ref(&quoted),
            false,
        );
        assert_eq!((r.found, r.failed), (1, 0));

        // A folder given twice, or inside another given: each name once.
        let twice = tmp.join("twice");
        std::fs::create_dir_all(twice.join("sub")).unwrap();
        std::fs::write(twice.join("sub/\"t.txt\""), b"x").unwrap();
        fix_jpeg(
            &[twice.clone(), twice.join("sub"), twice.clone()],
            true,
            false,
        )
        .unwrap();
        assert!(twice.join("sub/t.txt").exists());
        assert!(quoted.exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_stored_name_warning() {
        assert_eq!(stored_name_warning("normal.txt"), None);
        assert_eq!(stored_name_warning("☃ nieve.txt"), None);
        let w = stored_name_warning("foto 😀.jpg").unwrap();
        assert!(w.contains("it is kept as foto .jpg"), "{w}");
        // The whole name it is kept as, quotes off too; quotes alone are
        // said before uploading, not here.
        let w = stored_name_warning("\"foto 😀.jpg\"").unwrap();
        assert!(w.contains("it is kept as foto .jpg"), "{w}");
        assert_eq!(stored_name_warning("\"foto.jpg\""), None);
        assert_eq!(stored_name_warning("foto."), None);
    }

    #[test]
    fn test_resume_needs_the_same_version() {
        let opts = |update| UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            update,
            dry_run: false,
            on_conflict: OnConflict::Skip,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let t = 1_600_000_000_000u64;
        let mut existing = ExistingFiles::new();
        existing.insert((1, "half.001".into()), vec![(100, 51)]);
        existing.dates.insert(51, t);
        let mdates: HashMap<u64, u64> = [(51, t)].into_iter().collect();
        let none = HashSet::new();
        let d = |local, update| {
            decide(
                "half",
                250,
                local,
                Some(1),
                &existing,
                &mdates,
                &none,
                &opts(update),
            )
        };
        // Part 1 of this very file (its date): the rest is uploaded.
        assert_eq!(d(t, true), Decision::Resume);
        assert_eq!(d(t + 1000, false), Decision::Resume);
        // The file changed since part 1 went up: not resumed, since the
        // old part 1 would be joined with the new parts 2 and 3.
        assert_eq!(d(t + 60_000, true), Decision::Changed { old: vec![51] });
        assert_eq!(
            d(t + 60_000, false),
            Decision::Differs {
                cloud: vec![51],
                parts: true,
                size: 100
            }
        );
        // Older locally than the part: left alone with --update.
        assert_eq!(d(t - 60_000, true), Decision::Older { cloud: vec![51] });
    }

    #[test]
    fn test_decide() {
        let opts = |update| UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            update,
            dry_run: false,
            on_conflict: OnConflict::Skip,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let mut existing = ExistingFiles::new();
        existing.insert((1, "same.txt".into()), vec![(10, 11)]);
        existing.insert((1, "dup.txt".into()), vec![(10, 21), (10, 22)]);
        existing.insert((1, "sized.txt".into()), vec![(5, 31)]);
        // A file in 3 parts of 100 + 100 + 50.
        existing.insert((1, "big.001".into()), vec![(100, 41)]);
        existing.insert((1, "big.002".into()), vec![(100, 42)]);
        existing.insert((1, "big.003".into()), vec![(50, 43)]);
        existing.insert((1, "half.001".into()), vec![(100, 51)]);
        let t = 1_600_000_000_000u64;
        let none = HashSet::new();
        let mdates: HashMap<u64, u64> = [(11, t), (21, t), (22, t), (31, t), (41, t), (51, t)]
            .into_iter()
            .collect();
        let d = |name, size, local, update| {
            decide(
                name,
                size,
                local,
                Some(1),
                &existing,
                &mdates,
                &none,
                &opts(update),
            )
        };

        assert_eq!(d("new.txt", 10, t, true), Decision::New);
        assert_eq!(
            decide("x", 1, t, None, &existing, &mdates, &none, &opts(true)),
            Decision::New
        );
        assert_eq!(d("same.txt", 10, t, true), Decision::Unchanged);
        // Within the 2 s window either way: unchanged.
        assert_eq!(d("same.txt", 10, t + 2000, true), Decision::Unchanged);
        assert_eq!(d("same.txt", 10, t - 2000, true), Decision::Unchanged);
        assert_eq!(
            d("same.txt", 10, t + 3000, true),
            Decision::Changed { old: vec![11] }
        );
        // Without --update a newer file of the same size is left alone.
        assert_eq!(d("same.txt", 10, t + 3000, false), Decision::Unchanged);
        assert_eq!(
            d("same.txt", 10, t - 3000, true),
            Decision::Older { cloud: vec![11] }
        );
        // Another size but older locally: never put over the newer copy.
        assert_eq!(
            d("sized.txt", 10, t - 3000, true),
            Decision::Older { cloud: vec![31] }
        );
        // Without --skip-existing everything is uploaded.
        let plain = UploadOptions {
            skip_existing: false,
            ..opts(false)
        };
        assert_eq!(
            decide(
                "same.txt",
                10,
                t,
                Some(1),
                &existing,
                &mdates,
                &none,
                &plain
            ),
            Decision::New
        );
        assert_eq!(
            d("sized.txt", 10, t, true),
            Decision::Changed { old: vec![31] }
        );
        // Without --update another size is left alone (not a `name (1)`
        // copy), older or not; the same size is unchanged, whatever its date.
        assert_eq!(
            d("sized.txt", 10, t, false),
            Decision::Differs {
                cloud: vec![31],
                parts: false,
                size: 5
            }
        );
        assert_eq!(
            d("sized.txt", 10, t - 3000, false),
            Decision::Differs {
                cloud: vec![31],
                parts: false,
                size: 5
            }
        );
        assert_eq!(d("same.txt", 10, t - 3000, false), Decision::Unchanged);
        // Duplicates: both replaced.
        assert_eq!(
            d("dup.txt", 10, t + 5000, true),
            Decision::Changed { old: vec![21, 22] }
        );
        // Parts: all there, by the first part's date.
        assert_eq!(d("big", 250, t, true), Decision::Unchanged);
        let mut changed = match d("big", 250, t + 5000, true) {
            Decision::Changed { old } => old,
            other => panic!("{:?}", other),
        };
        changed.sort();
        assert_eq!(changed, [41, 42, 43]);
        assert!(matches!(d("big", 260, t, true), Decision::Changed { .. }));
        assert_eq!(d("half", 250, t, true), Decision::Resume);

        // Crossing the part size: one file now, parts in the cloud…
        let mut old = match d("big", 90, t, true) {
            Decision::Changed { old } => old,
            other => panic!("{:?}", other),
        };
        old.sort();
        assert_eq!(old, [41, 42, 43]);
        // Crossing the part size without --update: left alone too.
        assert_eq!(
            d("big", 90, t, false),
            Decision::Differs {
                cloud: vec![41, 42, 43],
                parts: true,
                size: 250
            }
        );
        // Parts of another size: left alone, older or not, with the parts'
        // IDs in order.
        assert_eq!(
            d("big", 260, t, false),
            Decision::Differs {
                cloud: vec![41, 42, 43],
                parts: true,
                size: 250
            }
        );
        assert_eq!(
            d("big", 260, t - 5000, false),
            Decision::Differs {
                cloud: vec![41, 42, 43],
                parts: true,
                size: 250
            }
        );
        // Complete parts and resuming are as with --update.
        assert_eq!(d("big", 250, t, false), Decision::Unchanged);
        assert_eq!(d("half", 250, t, false), Decision::Resume);
        // Duplicates of another size: one ID (the first), not `parts`.
        assert_eq!(
            d("dup.txt", 11, t, false),
            Decision::Differs {
                cloud: vec![21],
                parts: false,
                size: 10
            }
        );
        // --on-conflict overwrite: the cloud's copy is replaced, whatever
        // the dates, and every copy under the name goes.
        let overwrite = UploadOptions {
            on_conflict: OnConflict::Overwrite,
            ..opts(false)
        };
        let o = |name, size, local| {
            decide(
                name,
                size,
                local,
                Some(1),
                &existing,
                &mdates,
                &none,
                &overwrite,
            )
        };
        assert_eq!(
            o("sized.txt", 10, t - 9000),
            Decision::Changed { old: vec![31] }
        );
        assert_eq!(o("dup.txt", 11, t), Decision::Changed { old: vec![21, 22] });
        assert!(matches!(o("big", 260, t), Decision::Changed { .. }));
        // The same size is still unchanged, and a new file new.
        // The same size but newer locally: replaced too.
        assert_eq!(
            o("same.txt", 10, t + 9000),
            Decision::Changed { old: vec![11] }
        );
        assert_eq!(o("same.txt", 10, t), Decision::Unchanged);
        assert_eq!(o("new.txt", 10, t), Decision::New);
        // Only `name.001` in the cloud: taken for old parts…
        assert!(matches!(
            d("half", 10, t, false),
            Decision::Differs { parts: true, .. }
        ));
        // …unless `name.001` is a local file next to it: then it's that
        // file, and `half` is new (and never trashes it with --update).
        let siblings: HashSet<String> = ["half".to_string(), "half.001".to_string()].into();
        for update in [false, true] {
            assert_eq!(
                decide(
                    "half",
                    10,
                    t,
                    Some(1),
                    &existing,
                    &mdates,
                    &siblings,
                    &opts(update)
                ),
                Decision::New
            );
        }
        // …and parts now, one file in the cloud.
        existing.insert((1, "grown".into()), vec![(90, 61)]);
        let mdates: HashMap<u64, u64> = mdates.into_iter().chain([(61, t)]).collect();
        assert_eq!(
            decide(
                "grown",
                250,
                t,
                Some(1),
                &existing,
                &mdates,
                &none,
                &opts(true)
            ),
            Decision::Changed { old: vec![61] }
        );
        // Without --update: left alone, the whole file being the copy.
        assert_eq!(
            decide(
                "grown",
                250,
                t,
                Some(1),
                &existing,
                &mdates,
                &none,
                &opts(false)
            ),
            Decision::Differs {
                cloud: vec![61],
                parts: false,
                size: 90
            }
        );
    }

    #[test]
    fn test_mtime_ms() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_600_000_000_999);
        assert_eq!(mtime_ms(t), 1_600_000_000_000);
        assert_eq!(
            mtime_ms(std::time::UNIX_EPOCH - std::time::Duration::from_secs(5)),
            0
        );
    }

    #[test]
    fn test_keep_within_o2_limits() {
        let root = Path::new("/r");
        let long_dir = "d".repeat(256);
        let long_file = format!("{}.txt", "ñ".repeat(126)); // 256 bytes
        let mut deep = String::from("/r");
        for i in 0..20 {
            deep.push_str(&format!("/l{}", i));
        }
        let mut entries: Vec<(PathBuf, bool)> = vec![
            ("/r".into(), true),
            ("/r/ok.txt".into(), false),
            (format!("/r/{}", "ñ".repeat(125) + ".txt").into(), false), // 254 bytes
            (format!("/r/{}", long_file).into(), false),
            (format!("/r/{}", long_dir).into(), true),
            (format!("/r/{}/in.txt", long_dir).into(), false),
            (format!("/r/{}", "é".repeat(255)).into(), true), // 255 chars, 510 bytes
        ];
        // `/r` becomes level 1; l0 is level 2 … l18 is level 20, l19 is 21.
        let mut path = String::from("/r");
        for i in 0..20 {
            path.push_str(&format!("/l{}", i));
            entries.push((path.clone().into(), true));
        }
        entries.push((format!("{}/deep.txt", deep).into(), false));
        let rejected = keep_within_o2_limits(&mut entries, root, 1);
        let kept: Vec<String> = entries
            .iter()
            .map(|(p, _)| p.display().to_string())
            .collect();
        assert!(kept.contains(&"/r/ok.txt".to_string()));
        assert!(kept.iter().any(|k| k.ends_with(&"é".repeat(255))));
        assert!(kept.iter().any(|k| k.ends_with("/l18")));
        assert!(!kept
            .iter()
            .any(|k| k.contains("/l19") || k.contains(&long_dir) || k.contains(&long_file)));
        let why = |end: &str| {
            rejected
                .iter()
                .find(|(p, _, _)| p.display().to_string().ends_with(end))
                .map(|(_, d, r)| (*d, r.clone()))
        };
        assert!(why(&long_file).unwrap().1.contains("256 bytes"));
        assert!(why(&long_dir).unwrap().1.contains("256 characters"));
        assert!(why("/in.txt").unwrap().1.starts_with("in "));
        assert!(why("/l19").unwrap().1.contains("levels"));
        assert!(!why("/deep.txt").unwrap().0);
        assert_eq!(rejected.iter().filter(|(_, d, _)| !d).count(), 3);
    }

    #[test]
    fn test_folder_level() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        let folders = vec![f(1, "/", 0), f(2, "a", 1), f(3, "b", 2)];
        assert_eq!(folder_level(1, &folders), 0);
        assert_eq!(folder_level(3, &folders), 2);
    }

    /// Paths longer than Windows' old 260-character limit (MAX_PATH):
    /// walked, measured and opened the way `upload-dir` does, from a
    /// relative root as users type it. Run on Windows in CI with
    /// `LongPathsEnabled` off.
    #[test]
    fn test_long_local_paths() {
        use std::io::{Read, Seek};
        let root = PathBuf::from(format!("target/longpath-test-{}", std::process::id()));
        let mut dir = root.clone();
        for i in 0..8 {
            dir.push(format!("{:02}-{}", i, "x".repeat(48)));
        }
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{}.txt", "f".repeat(60)));
        std::fs::write(&file, b"hello long path").unwrap();
        assert!(std::path::absolute(&file).unwrap().as_os_str().len() > 400);

        let mut entries = Vec::new();
        let mut skipped = 0;
        walk_dir(&root, &mut entries, &mut skipped).unwrap();
        let found: Vec<&PathBuf> = entries.iter().filter(|(_, d)| !d).map(|(p, _)| p).collect();
        assert_eq!(found, [&file]);
        assert_eq!(dir_size(&root), 15);
        assert!(local_path_in(&root, &file).ends_with(&format!("{}.txt", "f".repeat(60))));
        let meta = std::fs::metadata(found[0]).unwrap();
        assert_eq!(meta.len(), 15);
        assert!(meta.modified().is_ok());
        let mut f = std::fs::File::open(found[0]).unwrap();
        f.seek(std::io::SeekFrom::Start(6)).unwrap();
        let mut rest = String::new();
        f.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "long path");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn test_is_empty_image() {
        assert!(is_empty_image("IMG-20220829-WA0008.jpg", 0));
        assert!(is_empty_image("a.HEIC", 0));
        assert!(!is_empty_image("a.jpg", 1));
        assert!(!is_empty_image("a.txt", 0));
        assert!(!is_empty_image("a.heif", 0));
        assert!(!is_empty_image("jpg", 0));
    }

    #[test]
    fn test_keep_extensions() {
        let wanted =
            normalize_extensions(&[".MP4".into(), " jpg ".into(), "".into(), "*.tar.GZ".into()]);
        assert_eq!(wanted, ["mp4", "jpg", "tar.gz"]);
        let root = Path::new("/a");
        let mut entries: Vec<(PathBuf, bool)> = [
            ("/a", true),
            ("/a/x.JPG", false),
            ("/a/doc.pdf", false),
            ("/a/b", true),
            ("/a/b/c", true),
            ("/a/b/c/v.mp4", false),
            ("/a/empty", true),
            ("/a/pdfs", true),
            ("/a/pdfs/y.pdf", false),
            ("/a/noext", false),
            ("/a/jpg", false),
            ("/a/xjpg", false),
            ("/a/t", true),
            ("/a/t/b.TAR.gz", false),
            ("/a/t/c.gz", false),
        ]
        .iter()
        .map(|(p, d)| (PathBuf::from(p), *d))
        .collect();
        keep_extensions(&mut entries, root, &wanted);
        let kept: Vec<&str> = entries.iter().map(|(p, _)| p.to_str().unwrap()).collect();
        assert_eq!(
            kept,
            [
                "/a",
                "/a/x.JPG",
                "/a/b",
                "/a/b/c",
                "/a/b/c/v.mp4",
                "/a/t",
                "/a/t/b.TAR.gz"
            ]
        );
    }
}
