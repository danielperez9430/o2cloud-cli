use super::*;

// ------------------------------------------------------------------
// Upload
// ------------------------------------------------------------------

/// Largest file O2 Cloud takes in one upload: the server announces it as
/// `sapi.upload.max-size-in-mb` (4096) in `/sapi/system/information`.
pub(super) const MAX_UPLOAD_MB: u64 = 4096;
/// Files up to this size go up whole: O2 Cloud's limit, which counts the
/// file, not the whole request (checked live: a file of exactly 4 GiB
/// goes up, one byte more is refused). Until 2.7.0 files went up in parts
/// from `DEFAULT_PART_SIZE` on, so a file of 4 GiB from `split -b 4G`
/// went up in two (#113).
pub const MAX_WHOLE_SIZE: u64 = MAX_UPLOAD_MB * 1024 * 1024;
/// The size of the parts larger files go up in. Smaller than the limit:
/// it is what tells this CLI's parts from someone's own `x.001`… (see
/// `download::made_by_cli`), so it can't change.
pub const DEFAULT_PART_SIZE: u64 = (MAX_UPLOAD_MB - 96) * 1024 * 1024;

/// Most parts a file is split into (`name.001` … `name.999`).
pub(super) const MAX_PARTS: u64 = 999;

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
    /// Files up to this size go up whole (`MAX_WHOLE_SIZE`; with
    /// `--part-size`, that size). At least `part_size`.
    pub whole_max: u64,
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
pub(super) enum Answer {
    Once(OnConflict),
    All(OnConflict),
    Quit,
}

/// Ask what to do with `local` (`size` bytes, modified at `local_ms`),
/// which the cloud has with `cloud_size` bytes (modified at `cloud_ms`).
pub(super) fn ask_conflict(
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
pub(super) const MODIFY_WINDOW_MS: u64 = 2000;

/// How long `upload-dir` waits, before deciding what to upload, for files
/// uploaded moments ago to show up in the listing (they take 10–60 s).
pub(super) const SETTLE_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// What `upload-dir` does with one local file, given what the cloud has.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Decision {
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
    pub(super) fn label(&self) -> &'static str {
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
pub(super) fn mtime_ms(t: std::time::SystemTime) -> u64 {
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
pub(super) fn decide(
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
    let Ok(pieces) = file_pieces(name, size, folder, existing, opts) else {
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
    // Someone's own `name.001`, `name.002`… (7-Zip volumes uploaded from
    // the website) aren't this file's parts, to be replaced or trashed:
    // the CLI's start at 001, follow on, and the first is its part size
    // (as `download` tells them apart).
    let ours = parts.iter().enumerate().all(|(i, (n, _))| *n == i + 1)
        && parts
            .first()
            .and_then(|(_, f)| f.iter().map(|(s, _)| *s).max())
            .is_some_and(|s| super::download::cli_part_size(s, Some(opts.part_size)));
    let parts = if ours { parts } else { Vec::new() };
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
    // A date in the future here (a camera's clock set wrong) isn't kept
    // by O2 Cloud, which puts the upload's instead: it would always look
    // newer, and be uploaded again on every run. Only a size tells then.
    let future = local_ms > crate::config::now_unix().saturating_add(60) * 1000;
    let newer = !future && cloud_ms.is_some_and(|c| local_ms > c + MODIFY_WINDOW_MS);
    let older_ids = || main_id.into_iter().collect::<Vec<_>>();
    // Another version: replaced with --update, unless older locally.
    // With --update, --on-conflict (or config.toml's) doesn't apply: an
    // older local copy never replaces the cloud's.
    let other_version = || {
        if opts.on_conflict == OnConflict::Overwrite && !opts.update {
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
pub(super) struct ExistingFiles {
    pub(super) files: HashMap<(u64, String), Vec<(u64, u64)>>,
    pub(super) parts: HashMap<(u64, String), std::collections::BTreeSet<usize>>,
    /// Each file's `modificationdate` (Unix ms), where O2 gave it.
    pub(super) dates: HashMap<u64, u64>,
    /// The names in each folder (a whole file's, a set of parts' base) by
    /// `match_key`, each with its lowest ID: those that differ only in how
    /// their accents are encoded (#84).
    pub(super) spellings: HashMap<(u64, String), HashMap<String, u64>>,
}

/// What the server calls a second upload of `name`: `a (1).txt`.
pub(super) fn duplicate_name(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{} (1).{}", stem, ext),
        _ => format!("{} (1)", name),
    }
}

/// `name.001` → (`name`, 1).
pub(super) fn split_part_name(name: &str) -> Option<(&str, usize)> {
    let base = name.get(..name.len().checked_sub(4)?)?;
    part_number(base, name)
        .filter(|_| !base.is_empty())
        .map(|n| (base, n))
}

impl ExistingFiles {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Names are compared as O2 Cloud stores them (see `o2_name`): a local
    /// `a 😀.txt` is the cloud's `a .txt`.
    pub(super) fn get(&self, key: &(u64, String)) -> Option<&Vec<(u64, u64)>> {
        self.files.get(&(key.0, o2_name(&key.1).into_owned()))
    }

    pub(super) fn add(&mut self, folder: u64, name: String, size: u64, id: u64) {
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
    pub(super) fn insert(&mut self, key: (u64, String), found: Vec<(u64, u64)>) {
        self.remove(&key);
        for (size, id) in found {
            self.add(key.0, key.1.clone(), size, id);
        }
    }

    #[cfg(test)]
    pub(super) fn remove(&mut self, key: &(u64, String)) {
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
    pub(super) fn same_date(&self, id: u64, local_ms: Option<u64>) -> bool {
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
    pub(super) fn spelling(&self, folder: Option<u64>, name: &str, exact: bool) -> String {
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
    pub(super) fn parts_of(&self, folder: u64, name: &str) -> Vec<(usize, &Vec<(u64, u64)>)> {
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

pub(super) fn existing_files(media: &[crate::api::MediaItem]) -> ExistingFiles {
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

/// The pieces the file `name` (`size` bytes) goes up as in `folder`, as
/// `upload_pieces` makes them with `opts`; but a file that would now go
/// up whole and that the folder has in parts of this CLI's, with no whole
/// copy, stays in parts: one between `DEFAULT_PART_SIZE` and
/// `MAX_WHOLE_SIZE`, which went up in parts until 2.7.0 (#113). So it is
/// found as up already (or resumed), not uploaded again whole next to its
/// parts.
pub(super) fn file_pieces(
    name: &str,
    size: u64,
    folder: u64,
    existing: &ExistingFiles,
    opts: &UploadOptions,
) -> Result<Vec<(String, u64, u64)>, O2Error> {
    let pieces = upload_pieces(name, size, opts.whole_max, opts.part_size)?;
    if pieces.len() > 1 || size <= opts.part_size {
        return Ok(pieces);
    }
    let whole_there = existing
        .get(&(folder, name.to_string()))
        .is_some_and(|f| !f.is_empty());
    let first_part = existing
        .parts_of(folder, name)
        .first()
        .filter(|(n, _)| *n == 1)
        .and_then(|(_, f)| f.iter().map(|(s, _)| *s).max());
    let in_parts =
        first_part.is_some_and(|s| super::download::cli_part_size(s, Some(opts.part_size)));
    if in_parts && !whole_there {
        return upload_pieces(name, size, opts.part_size, opts.part_size);
    }
    Ok(pieces)
}

/// The pieces a file of `size` bytes is uploaded as: `(name, offset,
/// length)`. One piece under the file's own name if it fits in
/// `whole_max`, else `name.001`, `name.002`, … of `part_size`.
///
/// The last part is always smaller than the others: that is how
/// `download` tells a complete set from one whose last parts are missing
/// (an upload cut short, or parts not listed yet). For a size that is an
/// exact multiple of `part_size`, the parts are made a little smaller.
pub(super) fn upload_pieces(
    name: &str,
    size: u64,
    whole_max: u64,
    part_size: u64,
) -> Result<Vec<(String, u64, u64)>, O2Error> {
    if size <= whole_max.max(part_size) {
        // In one piece, its own name is what the server sees (parts are
        // `name.001`…, which it takes).
        if let Some(reason) = crate::api::upload_name_problem(name) {
            if reason.contains(".tmp") {
                return Err(O2Error::Invalid(format!("{}: {}", name, reason)));
            }
        }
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
pub(super) fn part_name(name: &str, n: usize) -> String {
    format!("{}.{:03}", name, n)
}

/// The part number of `candidate` if it is a part of `base`
/// (`base.001` … `base.999`).
pub(super) fn part_number(base: &str, candidate: &str) -> Option<usize> {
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
pub(super) fn check_existing_parts(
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
pub(super) fn repeated_parts_problem(
    name: &str,
    size: u64,
    local_ms: u64,
    folder_id: u64,
    existing: &ExistingFiles,
    opts: &UploadOptions,
) -> Option<String> {
    let pieces = file_pieces(name, size, folder_id, existing, opts).ok()?;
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
pub(super) fn parts_complete(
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
pub(super) fn extra_part_copies(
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
pub(super) async fn trash_extra_part_copies(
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
            "  ⚠ {}: some of its parts are in the folder twice (ids: {}), but {cloud} \
             doesn't list them yet to check: left as they are. Running the command again \
             later moves the extra copies to the trash",
            name,
            extra
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            cloud = crate::service::name()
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
pub(super) fn confirm_extra_copies(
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
pub(super) fn existing_kept_copy(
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
pub(super) fn extra_file_copies(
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
pub(super) fn confirm_extra_file_copies(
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
pub(super) async fn fresh_folder_listing(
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
pub(super) async fn trash_extra_file_copies(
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
            "  ⚠ {}: it's in the folder more than once (ids: {}), but {cloud} doesn't list them \
             yet to check: left as they are. Running the command again later moves the extra \
             copies to the trash",
            name,
            ids(extra),
            cloud = crate::service::name()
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
pub(super) async fn delete_files_skipping_trashed_or_one(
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
pub(super) fn renamed_by_o2_warnings(
    local_dir: &Path,
    entries: &[(PathBuf, bool)],
    part_size: u64,
) {
    if let Some(name) = local_dir
        .canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
    {
        if let Some(stored) = crate::util::o2_renamed(&name, true) {
            crate::warn!(
                "  ⚠ {}/: {cloud} keeps it as {}/, so each run makes a new copy of the folder; \
                 rename it to {}",
                name,
                stored,
                crate::util::o2_steady_name(&name, true).unwrap_or_default(),
                cloud = crate::service::name()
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
                "  ⚠ {}/: {cloud} keeps it as {}/, so each run uploads it all again as a new \
                 copy; rename it with `o2cloud fix --apply {}`",
                shown,
                stored,
                crate::util::shell_arg(&local_dir.display().to_string()),
                cloud = crate::service::name()
            );
        } else if std::fs::metadata(path).map_or(true, |m| m.len() <= part_size) {
            files.push((shown, stored));
        }
    }
    // Each, as emoji are (#70), then what to do.
    for (shown, stored) in &files {
        crate::warn!(
            "  ⚠ {}: {cloud} keeps it as {}, so it isn't found again",
            shown,
            stored,
            cloud = crate::service::name()
        );
    }
    if !files.is_empty() {
        crate::warn!(
            "  ⚠ {} file(s) have names {cloud} changes (the quotes around them, a final dot), \
             so each run sends them again and {cloud} keeps another copy; rename them with \
             `o2cloud fix --apply {}`",
            files.len(),
            crate::util::shell_arg(&local_dir.display().to_string()),
            cloud = crate::service::name()
        );
    }
}

/// The warning for a file O2 Cloud will store under another name (it
/// drops emoji and similar characters), if it will.
pub(super) fn stored_name_warning(name: &str) -> Option<String> {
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
            "  ⚠ {}: {cloud} drops emoji and similar characters from names; it is kept as {}",
            name,
            stored,
            cloud = crate::service::name()
        )
    })
}

/// The result of uploading one local file.
pub(super) struct Uploaded {
    /// The media ID of each piece (one, or one per part), including
    /// pieces skipped because they were already there.
    pub(super) ids: Vec<u64>,
    /// How many pieces went up in parts (0 if the file wasn't split).
    pub(super) parts: usize,
    /// How many pieces were skipped (already in the folder).
    pub(super) skipped: usize,
    /// Not uploaded: an empty image, which O2 Cloud rejects (see
    /// `is_empty_image`).
    pub(super) empty: bool,
    /// The pieces sent this time, as sent: listings show them before the
    /// server does (see `cache::note_uploaded`).
    pub(super) sent: Vec<crate::cache::CachedItem>,
    /// Extra copies of its parts (a part there twice), or of it under its
    /// name (see `extra_file_copies`), moved to the trash.
    pub(super) trashed: Vec<u64>,
    /// Extra copies of it under its name, all alike, left in the folder
    /// (no `--delete`, or not confirmed): said by the caller.
    pub(super) duplicates: Vec<u64>,
}

/// Image types O2 Cloud rejects when the file is empty (`MED-1050`, or
/// `MED-1000` for HEIC). Tested: it takes other empty files, including
/// `.heif`, `.avif`, `.svg`, `.bmp`, `.tif`, `.ico`, `.psd` and RAW.
pub(super) const REJECTED_IF_EMPTY: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "heic"];

/// Whether a file `name` of `size` bytes is an empty image O2 Cloud
/// would reject, so it isn't sent.
pub(super) fn is_empty_image(name: &str, size: u64) -> bool {
    size == 0
        && Path::new(name).extension().is_some_and(|e| {
            REJECTED_IF_EMPTY.contains(&e.to_string_lossy().to_lowercase().as_str())
        })
}

/// Upload the local file `path` (`size` bytes) to `folder_id` as `name`,
/// in parts if it is larger than `opts.whole_max`. `existing` must list
/// the folder's files if `opts.skip_existing` is set or the file is split
/// (see `needs_listing`): with `opts.skip_existing`, pieces already there
/// are skipped.
#[allow(clippy::too_many_arguments)]
pub(super) async fn upload_local_file(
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
    let pieces = file_pieces(name, size, folder_id, existing, opts)?;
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
        if size > opts.whole_max {
            crate::detail!(
                "  {} is larger than {}: uploading it in {} parts ({}.001 …)",
                name,
                format_size(opts.whole_max),
                pieces.len(),
                name
            );
        } else {
            crate::detail!(
                "  {} is in {} parts in the cloud already ({}.001 …): kept so",
                name,
                pieces.len(),
                name
            );
        }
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
pub(super) struct LandedWant {
    pub(super) folder: u64,
    /// The name O2 Cloud keeps for it.
    pub(super) name: String,
    /// The server may have named it `name (n)` (the name was taken:
    /// `--on-conflict duplicate`, or a replacement beside the old copy).
    pub(super) renamed_too: bool,
    pub(super) size: u64,
    /// The modification date sent with it (Unix ms, whole seconds).
    pub(super) sent_ms: u64,
    /// Files that are never it (old copies being replaced, this run's).
    pub(super) not_these: HashSet<u64>,
}

/// Whether `candidate` is what the server names a second upload of
/// `name`: `a (2).txt` for `a.txt`.
pub(super) fn is_numbered_copy(candidate: &str, name: &str) -> bool {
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
pub(super) fn landed(
    items: &[crate::api::MediaItem],
    want: &LandedWant,
    since_ms: u64,
) -> Option<u64> {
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
pub(super) static RAN_STORED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

pub(super) fn ran_stored(id: u64) {
    RAN_STORED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(id);
}

pub(super) fn ran_stored_ids() -> Vec<u64> {
    RAN_STORED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// How long to wait for an unanswered upload of `size` bytes to show up:
/// 2 min, and 4 more per GB (O2 Cloud listed a 4 GB part over 10 min
/// after a `504`), up to 20 min. `O2CLOUD_LANDED_WAIT` (seconds) sets it.
pub(super) fn landed_patience(size: u64) -> std::time::Duration {
    match std::env::var("O2CLOUD_LANDED_WAIT")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        Some(secs) => std::time::Duration::from_secs(secs),
        None => patience_for(size),
    }
}

pub(super) fn patience_for(size: u64) -> std::time::Duration {
    let gb = size as f64 / 1e9;
    std::time::Duration::from_secs((120.0 + 240.0 * gb).min(1200.0) as u64)
}

/// Unanswered uploads waited for in vain this run: after two, an outage is
/// more likely than a slow answer, and the rest aren't waited for.
pub(super) static LANDED_MISSES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
pub(super) const LANDED_MAX_MISSES: usize = 2;

/// Call `probe` until it finds the upload or `patience` is over: after
/// 10 s, then 20, 40 and every 60 s. A lost session stops it (and is
/// returned); other errors are tried again.
pub(super) async fn poll_landed<F, Fut>(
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
pub(super) async fn await_landed(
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
        "  … {cloud} didn't answer for {} ({}), but it may have stored it: \
         waiting for it to show up (up to {} min)",
        want.name,
        crate::redact::text(&why.to_string()),
        patience.as_secs().div_ceil(60),
        cloud = crate::service::name()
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
                "  ⚠ {} didn't show up in {} min. {cloud} may still be storing it: wait a \
                 while before running the command again, or it may be sent twice (the extra \
                 copy of a part goes to the trash on a later run)",
                want.name,
                patience.as_secs().div_ceil(60),
                cloud = crate::service::name()
            );
        }
    }
    Ok(found)
}

/// What became of one file in `upload-dir`.
pub(super) enum FileOutcome {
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
pub(super) const VALIDATION_PATIENCE: std::time::Duration = std::time::Duration::from_secs(120);

/// `call` (a rename or delete in a replacement), waiting while O2 Cloud
/// still validates the file (`MED-1017`), up to `VALIDATION_PATIENCE`:
/// the cloud copy being replaced may be an upload of seconds ago.
pub(super) async fn when_validated<T, F, Fut>(name: &str, call: F) -> Result<T, O2Error>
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
pub(super) async fn waiting_for_validation<T, F, Fut>(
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
                        "  … {cloud} is still checking the copy of {} uploaded moments ago; \
                         waiting for it (up to {} s)",
                        name,
                        patience.as_secs(),
                        cloud = crate::service::name()
                    );
                    said = true;
                }
                crate::events::emit(
                    "waiting",
                    serde_json::json!({
                        "name": name, "reason": "validating", "sapi_code": "MED-1017",
                        "patience_s": null,
                    }),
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
pub(super) async fn replace_file(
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
pub(super) fn aside_name(name: &str, id: u64) -> Option<String> {
    let tmp = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{}.o2-replacing-{}.{}", stem, id, ext),
        _ => format!("{}~o2-replacing-{}", name, id),
    };
    crate::api::file_name_problem(&tmp).is_none().then_some(tmp)
}

/// `replace_file` by renaming the old copies (`aside`: ID, name, temporary
/// name) out of the way first.
#[allow(clippy::too_many_arguments)]
pub(super) async fn replace_stepping_aside(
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
pub(super) async fn rename_new(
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
pub(super) async fn replace_then_rename(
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
pub(super) fn find_folder(
    folders: &[crate::api::FolderEntry],
    name: &str,
    parent: u64,
) -> Option<u64> {
    find_folder_entry(folders, name, parent, false).map(|f| f.id)
}

/// The folder `name` inside `parent`, if it exists: the one of that very
/// name, else one whose name differs only in how its accents are encoded
/// (see `match_key`, #84), the composed one first, then the oldest. With
/// `exact` (a local sibling's name differs from it only so), only the
/// first.
pub(super) fn find_folder_entry<'a>(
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
pub(super) fn accent_twins(entries: &[(PathBuf, bool)]) -> HashSet<PathBuf> {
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
pub(super) fn folders_to_create(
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

/// Why `new` more folders won't fit in the account, whose folders are
/// `folders`, if they won't. The trash counts too: only the folders it
/// lists are known (what is inside them counts as well, so this can only
/// say too few), and only as much of it is asked for as could make the
/// difference.
pub(super) async fn folder_room_problem(
    client: &O2Client,
    auth: &AuthConfig,
    folders: &[crate::api::FolderEntry],
    new: usize,
) -> Option<String> {
    if new == 0 {
        return None;
    }
    let live = folders.iter().filter(|f| f.name != "/").count();
    let room = crate::api::MAX_FOLDERS.saturating_sub(live + new);
    let trashed = if live + new > crate::api::MAX_FOLDERS {
        0
    } else {
        client
            .trash_folders_at_least(room + 1, auth)
            .await
            .unwrap_or(0)
    };
    folder_limit_problem(live, trashed, new)
}

/// Why an upload needing `new` folders won't fit in an account with
/// `live` folders and at least `trashed` in the trash, if it won't.
pub(super) fn folder_limit_problem(live: usize, trashed: usize, new: usize) -> Option<String> {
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
    // Fewer at a time doesn't help: the limit is on all the account has.
    let advice = if new > max {
        "it doesn't fit even in an empty account"
    } else {
        "delete folders to make room"
    };
    Some(format!(
        "this needs {} new folder(s), but the account has {} folder(s){} and {cloud} allows \
         {} in the whole account, however many uploads make them (FOL-1035): {}",
        new,
        live,
        trash,
        max,
        advice,
        cloud = crate::service::name()
    ))
}

/// `err` with the reason, if O2 Cloud rejected the JPEG at `path`
/// (`MED-1000`) because of a colour profile it can't read.
pub(super) fn explain_rejection(err: O2Error, path: &Path) -> O2Error {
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
pub(super) struct NameFixes {
    pub(super) results: Vec<serde_json::Value>,
    /// Names O2 Cloud changes.
    pub(super) found: usize,
    pub(super) renamed: usize,
    pub(super) failed: usize,
    /// Files whose name is about to change: left to the next run for the
    /// extension and colour checks (their extension is the name's end,
    /// `jpg"`, until then).
    pub(super) files: HashSet<PathBuf>,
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
pub(super) fn fix_names(entries: &[(PathBuf, bool)], given: &[PathBuf], apply: bool) -> NameFixes {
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
        if !is_dir && std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_WHOLE_SIZE) {
            crate::detail!(
                "  = {}: left as it is; it goes up in parts, whose names {cloud} keeps",
                path.display(),
                cloud = crate::service::name()
            );
            continue;
        }
        out.found += 1;
        if given.contains(path) {
            crate::warn!(
                "  ⚠ {}: {cloud} keeps it as {}, so it can't find it again; rename it yourself \
                 to {} (what you give fix isn't renamed)",
                path.display(),
                stored,
                steady,
                cloud = crate::service::name()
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
                "  ⚠ {}{}: {cloud} takes the quotes around a name off, and nothing is left of \
                 this one, so it can't upload it; rename it yourself",
                path.display(),
                slash,
                cloud = crate::service::name()
            );
            entry["fixed"] = false.into();
        } else if let Some(why) = refused {
            if apply {
                out.failed += 1;
                entry["error"] = why.clone().into();
            }
            crate::warn!(
                "  ⚠ {}{}: {cloud} keeps it as {}{}, so it can't find it again; it can't be \
                 renamed to {}{}: {}; rename it yourself",
                path.display(),
                slash,
                stored,
                slash,
                new_name,
                slash,
                why,
                cloud = crate::service::name()
            );
            entry["fixed"] = false.into();
        } else if !apply {
            crate::info!(
                "  • {}{}: {cloud} keeps it as {}{}, so it can't find it again and sends it \
                 each time{}; --apply renames it to {}{}",
                path.display(),
                slash,
                stored,
                slash,
                also,
                new_name,
                slash,
                cloud = crate::service::name()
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
                                    "    ({cloud} keeps .{} files as plain files, without a \
                                     preview or player)",
                                    m.is.extension(),
                                    cloud = crate::service::name()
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
            "✓ Renamed {} of {} whose names {cloud} changes (the quotes around them, a final \
             dot).",
            names.renamed,
            names.found,
            cloud = crate::service::name()
        );
    } else if names.found > 0 {
        crate::info!(
            "→ {} whose names {cloud} changes (the quotes around them, a final dot): it can't \
             find them again, so upload-dir sends them each time and keeps a `name (1)` copy; \
             run again with --apply to rename them (their contents and dates don't change).",
            names.found,
            cloud = crate::service::name()
        );
    }
    if wrong_extension == 0 && mislabelled == 0 && damaged == 0 && names.found == 0 {
        crate::info!(
            "✓ All of them are what their extension says, and none has a colour profile \
             {cloud} can't read.",
            cloud = crate::service::name()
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
             with the wrong program or not at all, and {cloud} may reject them); run again \
             with --apply to rename them (the files themselves don't change).",
            wrong_extension,
            cloud = crate::service::name()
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
        let found = results.len();
        for entry in results {
            crate::output::item(&fix_item(entry));
        }
        crate::output::summary(serde_json::json!({
            "checked": files.len(),
            "found": found,
            "fixed": names.renamed + renamed + fixed,
            "failed": failed,
        }));
    }
    if failed > 0 {
        return Err(O2Error::Invalid(format!(
            "{} file(s) couldn't be read, renamed or repaired",
            failed
        )));
    }
    Ok(())
}

/// A `fix` entry (`path` local, `fixed`, `error` said) as an item of the
/// output for programs: `local` absolute, `action` (`fixed`, `found`,
/// `failed`), the error as an object.
pub(super) fn fix_item(mut e: serde_json::Value) -> serde_json::Value {
    let Some(map) = e.as_object_mut() else {
        return e;
    };
    if let Some(serde_json::Value::String(path)) = map.remove("path") {
        let path = PathBuf::from(path);
        let abs = std::path::absolute(&path).unwrap_or(path);
        map.insert(
            "local".into(),
            super::plain_path(abs).display().to_string().into(),
        );
    }
    let fixed = map.remove("fixed").is_some_and(|f| f == true);
    let error = map.remove("error");
    let action = match (&error, fixed) {
        (Some(serde_json::Value::String(message)), _) => {
            map.insert(
                "error".into(),
                O2Error::Invalid(message.clone()).item_json(),
            );
            "failed"
        }
        (_, true) => "fixed",
        _ => "found",
    };
    map.insert("action".into(), action.into());
    e
}

/// Replace `path` with its repaired contents: written to a temporary
/// file in the same folder, checked, given the original's modification
/// date and permissions, then renamed over it.
pub(super) fn rewrite_keeping_date(path: &Path, original: &[u8]) -> Result<(), O2Error> {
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

/// `media` (the listing of `folder_id`) with what this CLI uploaded there
/// in the last few minutes that it doesn't show yet and that wasn't
/// deleted since (the change log says). The folder's listing can lag
/// behind the change log: then nothing is pending in the cache any more,
/// but the folder's listing still lacks it, and a file (or the parts of
/// one) sent a moment ago was sent again as a new copy (#113).
pub(super) async fn with_recent_uploads(
    client: &O2Client,
    auth: &AuthConfig,
    folder_id: u64,
    mut media: Vec<crate::api::MediaItem>,
) -> Result<Vec<crate::api::MediaItem>, O2Error> {
    let recent: Vec<(u64, crate::cache::CachedItem)> =
        crate::cache::recent_in(&auth.msisdn, folder_id)
            .into_iter()
            .filter(|(_, r)| !media.iter().any(|m| m.id == r.id))
            .collect();
    let Some(first) = recent.iter().map(|(at, _)| *at).min() else {
        return Ok(media);
    };
    // A margin for the difference between this clock and the server's.
    let from = first.saturating_sub(300) * 1000;
    let deleted: HashSet<u64> = client
        .deleted_since(from, auth)
        .await?
        .into_iter()
        .collect();
    crate::log::debug(
        "listing",
        "recent uploads not listed in the folder yet",
        serde_json::json!({
            "folder": folder_id,
            "ids": recent.iter().map(|(_, r)| r.id).collect::<Vec<_>>(),
            "deleted": recent.iter().filter(|(_, r)| deleted.contains(&r.id)).map(|(_, r)| r.id).collect::<Vec<_>>(),
        }),
    );
    media.extend(
        recent
            .iter()
            .filter(|(_, r)| !deleted.contains(&r.id))
            .map(|(_, r)| crate::api::MediaItem::from_cached(r)),
    );
    Ok(media)
}

/// Whether uploading needs the cloud's file listing: to skip what is
/// already there, or to check for old parts before a split upload.
pub(super) fn needs_listing(opts: &UploadOptions, largest_file: u64) -> bool {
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
pub(super) async fn root_folder_id(client: &O2Client, auth: &AuthConfig) -> Result<u64, O2Error> {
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
            "{} is empty, and {cloud} rejects empty .{} images",
            name,
            REJECTED_IF_EMPTY.join(", ."),
            cloud = crate::service::name()
        )));
    }
    // A name O2 Cloud changes: never found again by it (in parts, the
    // parts' names are kept as they are).
    if size <= opts.whole_max {
        if let Some(stored) = crate::util::o2_renamed(&name, false) {
            crate::warn!(
                "  ⚠ {}: {cloud} keeps it as {}, so it won't find it again under its name and \
                 each upload makes a new copy; rename it to {} first",
                name,
                stored,
                crate::util::o2_steady_name(&name, false).unwrap_or_default(),
                cloud = crate::service::name()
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
            None => {
                let media = client.get_folder_media(folder_id, auth).await?;
                with_recent_uploads(client, auth, folder_id, media).await?
            }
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
                // Like declining any other confirmation: cancelled.
                Answer::Quit => return Err(O2Error::Cancelled),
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

    // A bar of its own, unless sent with others (`-j`: theirs).
    let bar = (opts.jobs <= 1).then(|| crate::ui::start("Uploading", 1, size));
    // Where the file is here, absolute: its item's `local`.
    let abs = std::path::absolute(local_path).unwrap_or(local_path.to_path_buf());
    let key = serde_json::json!({ "local": super::plain_path(abs).display().to_string() });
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
    // With others at once (`-j`), which file it was.
    let done = if opts.jobs > 1 {
        format!("{}: {}", local_path.display(), done)
    } else {
        done.to_string()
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

/// A file's result, kept for the caller (which writes it as an item, see
/// `upload_item`).
pub(super) fn output_entry(entries: &mut Vec<serde_json::Value>, entry: serde_json::Value) {
    entries.push(entry);
}

/// An upload's entry (as the upload code builds it: `id` or `parts`,
/// `local` as given or, with `root`, relative to it, `cloud`, …) as an
/// item of the output for programs (`docs/SCHEMA.md`): `ids` always, the
/// actions of schema 2 with `reason`, `local` absolute, `rel`, `path` in
/// the cloud (`cloud_dir` is the folder the files go into, or the one
/// that stands for `root`), `existing` and the error as an object.
pub(super) fn upload_item(
    mut e: serde_json::Value,
    root: Option<&Path>,
    cloud_dir: Option<&str>,
) -> serde_json::Value {
    use serde_json::Value;
    let Some(map) = e.as_object_mut() else {
        return e;
    };
    let ids_of = |m: &mut serde_json::Map<String, Value>| -> Option<Value> {
        let id = m.remove("id");
        let parts = m.remove("parts");
        match (parts, id) {
            (Some(Value::Array(parts)), _) => Some(Value::Array(parts)),
            (_, Some(id)) if id.is_u64() => Some(Value::Array(vec![id])),
            _ => None,
        }
    };
    let ids = ids_of(map);
    if !map.contains_key("ids") {
        map.insert(
            "ids".into(),
            ids.unwrap_or_else(|| Value::Array(Vec::new())),
        );
    }
    map.remove("skipped");
    map.remove("dry_run");
    let empty = map.remove("empty").is_some_and(|v| v == true);
    // Where it is here and in the cloud.
    let given = map
        .get("local")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let (local, rel) = match root {
        Some(root) => (root.join(&given), Some(given.clone())),
        None => (PathBuf::from(&given), None),
    };
    let local = std::path::absolute(&local).unwrap_or(local);
    map.insert(
        "local".into(),
        super::plain_path(local).display().to_string().into(),
    );
    if let Some(rel) = &rel {
        map.insert("rel".into(), rel.clone().into());
    }
    let name = map.get("name").and_then(Value::as_str).map(str::to_string);
    if let (Some(dir), Some(name)) = (cloud_dir, &name) {
        let mut folder = dir.to_string();
        if let Some((sub, _)) = rel.as_deref().and_then(|r| r.rsplit_once('/')) {
            folder = join_path(&folder, sub);
        }
        map.insert("path".into(), join_path(&folder, name).into());
    }
    // What was there already, on a conflict.
    if let Some(Value::Object(mut there)) = map.remove("cloud") {
        let ids = ids_of(&mut there).unwrap_or_else(|| Value::Array(Vec::new()));
        there.insert("ids".into(), ids);
        map.insert("existing".into(), Value::Object(there));
    }
    if let Some(old) = map.remove("replaces") {
        map.insert("replaced".into(), old);
    }
    let action = map.get("action").and_then(Value::as_str).unwrap_or("");
    let (action, reason) = match action {
        "" if empty => ("skipped", Some("empty")),
        "empty" => ("skipped", Some("empty")),
        "skipped" | "unchanged" => ("skipped", Some("same")),
        "older" => ("skipped", Some("older")),
        "differs" => ("skipped", Some("differs")),
        "upload" => ("uploaded", None),
        "update" => ("updated", None),
        "resume" => ("resumed", None),
        other => (other, None),
    };
    let action = action.to_string();
    if let Some(reason) = reason {
        map.insert("reason".into(), reason.into());
    }
    if let Some(Value::String(message)) = map.get("error").cloned() {
        let error = if action == "conflict" {
            O2Error::Conflict(message).item_json()
        } else {
            // A message only, kept as it is.
            serde_json::json!({
                "code": "api_error", "message": message, "retryable": false,
                "status": null, "sapi_code": null,
            })
        };
        map.insert("error".into(), error);
    }
    if !action.is_empty() {
        map.insert("action".into(), action.into());
    }
    map.insert("kind".into(), "file".into());
    // The common fields first, in the order of docs/SCHEMA.md, then the rest.
    let mut ordered = serde_json::Map::new();
    for key in [
        "kind", "action", "reason", "ids", "name", "path", "folderid", "local", "rel", "size",
    ] {
        if let Some(v) = map.shift_remove(key) {
            ordered.insert(key.into(), v);
        }
    }
    ordered.append(map);
    Value::Object(ordered)
}
