use super::*;

// ------------------------------------------------------------------
// List
// ------------------------------------------------------------------

/// How `ls` orders files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Date,
    // When the file was added to the account (the web's "added date").
    Added,
}

/// Display options for `ls`.
#[derive(Debug, Clone, Default)]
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
            crate::output::summary(serde_json::json!({
                "path": "/", "folders": 0, "files": 0, "bytes": 0, "total": 0,
            }));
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
pub(super) struct Tree<'a> {
    pub(super) folders: &'a [crate::api::FolderEntry],
    pub(super) folder_name: &'a HashMap<u64, String>,
    /// Each folder's subfolders, in the order of `folders`.
    pub(super) children: HashMap<u64, Vec<&'a crate::api::FolderEntry>>,
    /// The folder each file is shown in, in the order of `media`.
    pub(super) shown_in: Vec<(u64, &'a crate::api::MediaItem)>,
    /// The files shown in each folder, in the order of `media`.
    pub(super) files: HashMap<u64, Vec<&'a crate::api::MediaItem>>,
    /// Paths of the folders asked for so far (see `path`).
    pub(super) paths: std::cell::RefCell<HashMap<u64, String>>,
    /// Each folder's parent, made the first time a path is asked for.
    pub(super) parents: std::cell::OnceCell<HashMap<u64, u64>>,
}

impl<'a> Tree<'a> {
    pub(super) fn new(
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
            parents: Default::default(),
        }
    }

    /// The files shown in `folder` itself.
    pub(super) fn files_in(
        &self,
        folder: u64,
    ) -> impl Iterator<Item = &'a crate::api::MediaItem> + '_ {
        self.files.get(&folder).into_iter().flatten().copied()
    }

    /// The subfolders of `folder`.
    pub(super) fn children(
        &self,
        folder: u64,
    ) -> impl Iterator<Item = &'a crate::api::FolderEntry> + '_ {
        self.children.get(&folder).into_iter().flatten().copied()
    }

    /// `folder` and every folder below it.
    pub(super) fn subtree(&self, folder: u64) -> std::collections::HashSet<u64> {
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
    pub(super) fn files_under(
        &self,
        folder: u64,
    ) -> impl Iterator<Item = &'a crate::api::MediaItem> + '_ {
        let ids = self.subtree(folder);
        self.shown_in
            .iter()
            .filter(move |(f, _)| ids.contains(f))
            .map(|&(_, m)| m)
    }

    /// Number of files and their total size in `folder` and below.
    pub(super) fn totals(&self, folder: u64) -> (usize, u64) {
        self.subtree(folder)
            .iter()
            .flat_map(|&id| self.files_in(id))
            .fold((0, 0), |(n, size), m| (n + 1, size + m.size.unwrap_or(0)))
    }

    /// `resolve_path`, remembered per folder.
    pub(super) fn path(&self, folder: u64) -> String {
        if let Some(path) = self.paths.borrow().get(&folder) {
            return path.clone();
        }
        // As `resolve_path`, with each parent looked up in a map rather
        // than in the list (10k folders, each a few levels deep).
        let parents = self
            .parents
            .get_or_init(|| self.folders.iter().map(|f| (f.id, f.parentid)).collect());
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = folder;
        let mut seen = std::collections::HashSet::new();
        while seen.insert(cur) {
            if let Some(name) = self.folder_name.get(&cur) {
                if name == "/" {
                    break;
                }
                parts.push(name);
            }
            cur = parents.get(&cur).copied().unwrap_or(0);
            if cur == 0 {
                break;
            }
        }
        parts.reverse();
        let path = format!("/{}", parts.join("/"));
        self.paths.borrow_mut().insert(folder, path.clone());
        path
    }
}

/// Case-insensitive match of `name` against a pattern where `*` matches
/// any run of characters and `?` exactly one.
pub(super) fn glob_match(pattern: &str, name: &str) -> bool {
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

pub(super) fn name_matches(name: &str, opts: &ListOptions) -> bool {
    opts.pattern.as_deref().is_none_or(|p| glob_match(p, name))
}

/// The date shown and sorted on: when the file was created (for a photo,
/// when it was taken), or else when it was uploaded. Unix milliseconds.
pub(super) fn file_date(item: &crate::api::MediaItem) -> Option<u64> {
    item.creationdate.or(item.date)
}

/// When the file was added to the account; for a file listed before
/// O2 Cloud said so, when it last changed there. Unix milliseconds.
pub(super) fn added_date(item: &crate::api::MediaItem) -> Option<u64> {
    item.uploaded.or(item.date)
}

/// The date `ls -l` shows: when the file was added with `-s added`
/// (none if O2 Cloud didn't say, as in JSON), else `file_date`.
pub(super) fn shown_date(item: &crate::api::MediaItem, opts: &ListOptions) -> Option<u64> {
    match opts.sort {
        SortKey::Added => item.uploaded,
        _ => file_date(item),
    }
}

pub(super) fn format_date(ms: Option<u64>) -> String {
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
pub(super) fn sort_files(files: &mut [&crate::api::MediaItem], opts: &ListOptions) {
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

pub(super) fn sort_folders(folders: &mut [&crate::api::FolderEntry]) {
    folders.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// `folder_id` and every folder below it.
pub(super) fn subtree_ids(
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
pub(super) fn select_files<'a>(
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

pub(super) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", n, if n == 1 { one } else { many })
}

/// A file, as an item of the output for programs (`docs/SCHEMA.md`):
/// serialized as it is, without a `Value` per file (a listing has 300k).
#[derive(serde::Serialize)]
pub(super) struct FileItem<'a> {
    kind: &'static str,
    ids: [u64; 1],
    name: Option<&'a str>,
    path: String,
    folderid: Option<u64>,
    size: Option<u64>,
    date: serde_json::Value,
    added: serde_json::Value,
}

pub(super) fn file_item(item: &crate::api::MediaItem, path: String) -> FileItem<'_> {
    FileItem {
        kind: "file",
        ids: [item.id],
        name: item.name.as_deref(),
        path,
        folderid: item.folderid,
        size: item.size,
        date: format_date_iso(file_date(item)),
        added: format_date_iso(item.uploaded),
    }
}

/// A folder, as an item of the output for programs.
pub(super) fn folder_item(f: &crate::api::FolderEntry, path: String) -> serde_json::Value {
    serde_json::json!({
        "kind": "folder",
        "ids": [f.id],
        "name": f.name,
        "path": path,
        "folderid": f.parentid,
    })
}

/// `name` in the folder at `folder_path`.
pub(super) fn join_path(folder_path: &str, name: &str) -> String {
    if folder_path == "/" {
        format!("/{name}")
    } else {
        format!("{folder_path}/{name}")
    }
}

/// Footer for the table views: what matched, its size, and how many
/// files weren't shown.
pub(super) fn print_summary(folders: usize, shown: usize, total: usize, total_size: u64) {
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

pub(super) fn print_folder_contents(tree: &Tree, target: u64, opts: &ListOptions) {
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
        for (f, totals) in child_folders.iter().zip(&folder_sizes) {
            let (n, size) = totals.unzip();
            let mut item = folder_item(f, join_path(&path, &f.name));
            item["files"] = n.into();
            item["size"] = size.into();
            crate::output::item(&item);
        }
        for m in &files {
            crate::output::item(&file_item(
                m,
                join_path(&path, m.name.as_deref().unwrap_or("?")),
            ));
        }
        let folders_size: u64 = folder_sizes.iter().flatten().map(|&(_, size)| size).sum();
        crate::output::summary(serde_json::json!({
            "path": path,
            "folders": child_folders.len(),
            "files": files.len(),
            "bytes": total_size + folders_size,
            "total": total,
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

pub(super) fn print_flat_all(tree: &Tree, target: u64, opts: &ListOptions) {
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
        for m in &files {
            crate::output::item(&file_item(m, full_path(m)));
        }
        crate::output::summary(serde_json::json!({
            // `bytes` and `total` of every file that matches, as `ls` of
            // one folder and `find`; `files` those shown (`--limit`).
            "files": files.len(),
            "bytes": total_size,
            "total": total,
        }));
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

pub(super) fn print_tree(
    tree: &Tree,
    current: u64,
    prefix: &str,
    is_last: bool,
    opts: &ListOptions,
) {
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
pub(super) fn resolve_target(
    path: Option<String>,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
) -> Result<u64, O2Error> {
    resolve_folder(path, folders, folder_name, true)
}

/// A folder by its path, as `resolve_target`; with `any_case`, a name
/// that differs only in case is taken too when it is the only one (the
/// server's names are case-sensitive: `Docs` and `DOCS` are two). For
/// what deletes, shares or moves, the name as it is (`resolve_item`).
pub(super) fn resolve_folder(
    path: Option<String>,
    folders: &[crate::api::FolderEntry],
    folder_name: &HashMap<u64, String>,
    any_case: bool,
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

    // `folder:<id>`: that folder only, or nothing.
    match super::typed_id(&path) {
        Some((super::IdKind::Folder, id)) if folder_name.contains_key(&id) => return Ok(id),
        Some((super::IdKind::Folder, id)) => return Err(super::no_such(super::IdKind::Folder, id)),
        Some(_) => {
            return Err(O2Error::Invalid(format!(
                "'{}' isn't a folder: give a folder's ID, folder:<id> or path",
                path
            )))
        }
        None => {}
    }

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
                let fuzzy = match same_key {
                    Some(id) => Some(id),
                    None if any_case => {
                        let other_case: Vec<u64> = kids
                            .iter()
                            .filter(|kid| {
                                folder_name.get(kid).is_some_and(|name| {
                                    crate::util::match_key(name).to_lowercase() == lower
                                })
                            })
                            .copied()
                            .collect();
                        // Two of them (`Docs`, `DOCS`): not the first one
                        // listed, but which.
                        if other_case.len() > 1 {
                            let names: Vec<String> = other_case
                                .iter()
                                .filter_map(|id| folder_name.get(id).cloned())
                                .collect();
                            return Err(O2Error::Ambiguous(format!(
                                "'{}' could be any of these folders, which differ only in \
                                 case: {}; give its exact name",
                                part,
                                names.join(", ")
                            )));
                        }
                        other_case.first().copied()
                    }
                    None => None,
                };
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

pub(super) fn resolve_path(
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
// Find
// ------------------------------------------------------------------
