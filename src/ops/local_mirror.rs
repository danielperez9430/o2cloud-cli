//! `download-dir --update --delete`: what a local folder has that its
//! cloud folder doesn't, and moving it aside (never deleting it): into
//! `.o2cloud-trash/<date>/` inside the folder, where it can be taken back.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::error::O2Error;

/// The folder, inside the mirrored one, where what `--delete` takes away
/// goes. Hidden, so `upload-dir` never uploads it and `--delete` never
/// looks in it.
pub const LOCAL_TRASH: &str = ".o2cloud-trash";

/// A local file the cloud folder doesn't have, as it was when found.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Extra {
    /// Its path inside the output directory.
    pub rel: PathBuf,
    pub len: u64,
    pub mtime: Option<SystemTime>,
}

/// What `--delete` would take away locally.
#[derive(Debug, Default)]
pub(super) struct LocalPlan {
    /// The files, in path order.
    pub files: Vec<Extra>,
    /// The folders the cloud doesn't have (inside the output directory),
    /// deepest first: removed once empty, never with something in them.
    pub dirs: Vec<PathBuf>,
    /// The files in the local folder (hidden and system ones left out):
    /// what the half limit counts against.
    pub local_files: usize,
}

/// `rel` as the cloud and a disk may tell names apart: by `match_key` (an
/// `é` composed or not, emoji dropped) and in any case, everywhere (two
/// cloud names that differ only in case come down as `x` and `x (<id>)`,
/// and a disk on Linux may ignore case too): a name matched so is kept.
pub(super) fn path_key(rel: &Path) -> String {
    rel.components()
        .map(|c| crate::util::match_key(&c.as_os_str().to_string_lossy()).to_lowercase())
        .collect::<Vec<_>>()
        .join("/")
}

/// What `mirror` (inside `out_root`) has that `expected` (the files and
/// folders the download writes, inside `out_root`) doesn't. Hidden and
/// system files are never taken (`.git`, `.DS_Store`, a download under
/// way), nor what's under a symlinked folder.
pub(super) fn plan(
    out_root: &Path,
    mirror: &Path,
    expected: impl IntoIterator<Item = PathBuf>,
) -> Result<LocalPlan, O2Error> {
    let root = out_root.join(mirror);
    if !root.is_dir() {
        return Ok(LocalPlan::default());
    }
    let mut keep: HashSet<String> = HashSet::new();
    for rel in expected {
        for a in rel.ancestors() {
            if !keep.insert(path_key(a)) {
                break;
            }
        }
    }
    let mut entries = Vec::new();
    let mut skipped = 0;
    super::upload_dir::walk_dir(&root, &mut entries, &mut skipped)?;
    let mut out = LocalPlan::default();
    for (path, is_dir) in entries {
        let Ok(rel) = path.strip_prefix(out_root) else {
            continue;
        };
        if path == root {
            continue;
        }
        let known = keep.contains(&path_key(rel));
        if is_dir {
            if !known {
                out.dirs.push(rel.to_path_buf());
            }
            continue;
        }
        out.local_files += 1;
        if !known {
            let meta = std::fs::metadata(&path).ok();
            out.files.push(Extra {
                rel: rel.to_path_buf(),
                len: meta.as_ref().map_or(0, |m| m.len()),
                mtime: meta.and_then(|m| m.modified().ok()),
            });
        }
    }
    out.files.sort_by(|a, b| a.rel.cmp(&b.rel));
    out.dirs
        .sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    // Only folders that end up empty: one with something kept (a hidden
    // file, `.DS_Store`) stays, and isn't said to go.
    let mut gone: HashSet<PathBuf> = out.files.iter().map(|e| e.rel.clone()).collect();
    let mut dirs = Vec::new();
    for d in std::mem::take(&mut out.dirs) {
        let empties = std::fs::read_dir(out_root.join(&d)).is_ok_and(|read| {
            read.flatten().all(|e| {
                e.path()
                    .strip_prefix(out_root)
                    .is_ok_and(|rel| gone.contains(rel))
            })
        });
        if empties {
            gone.insert(d.clone());
            dirs.push(d);
        }
    }
    out.dirs = dirs;
    Ok(out)
}

/// Why `plan` is beyond what `--delete` may do: more than `max` files,
/// or, unless `--delete-max` was given (`explicit`), more than half the
/// local folder's files; or all of them, with the cloud folder empty.
pub(super) fn limit(
    plan: &LocalPlan,
    max: usize,
    explicit: bool,
    cloud_files: usize,
) -> Option<String> {
    let n = plan.files.len();
    if n == 0 {
        return None;
    }
    if cloud_files == 0 {
        return Some(format!(
            "--delete: the cloud folder has no files, so it would take away all {} here; \
             is it the right folder?",
            n
        ));
    }
    if n > max {
        return Some(format!(
            "--delete would move {} local files aside, more than {} (--delete-max): check \
             the list with --dry-run -v, and if it is right run again with --delete-max {}",
            n, max, n
        ));
    }
    if !explicit && n > 20 && n * 2 > plan.local_files {
        return Some(format!(
            "--delete would move {} of the local folder's {} files aside, more than half: \
             check the list with --dry-run -v, and if it is right run again with \
             --delete-max {}",
            n, plan.local_files, n
        ));
    }
    None
}

/// Where this run's files go: `<mirror>/.o2cloud-trash/<UTC date and
/// time>`, a name every system allows.
pub(super) fn trash_dir(out_root: &Path, mirror: &Path) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let stamp = super::format_date_iso(Some(now))
        .as_str()
        .unwrap_or("now")
        .replace([':', '.'], "-");
    out_root.join(mirror).join(LOCAL_TRASH).join(stamp)
}

/// Move `extra` (inside `out_root`) into `trash`, keeping its path
/// inside `mirror`, if it is still as `plan` found it. `Ok(false)`: it
/// changed meanwhile, and stays.
pub(super) fn move_aside(
    out_root: &Path,
    mirror: &Path,
    trash: &Path,
    extra: &Extra,
) -> std::io::Result<bool> {
    let from = out_root.join(&extra.rel);
    let meta = std::fs::metadata(&from)?;
    if meta.len() != extra.len || meta.modified().ok() != extra.mtime {
        return Ok(false);
    }
    let inside = extra.rel.strip_prefix(mirror).unwrap_or(&extra.rel);
    let to = free_name(&trash.join(inside));
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&from, &to)?;
    Ok(true)
}

/// `path`, or if something is there already, `path` with ` (2)`, ` (3)`…
/// before its extension: nothing in the trash is ever replaced.
pub(super) fn free_name(path: &Path) -> PathBuf {
    if std::fs::symlink_metadata(path).is_err() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|n| path.with_file_name(format!("{} ({}){}", stem, n, ext)))
        .find(|p| std::fs::symlink_metadata(p).is_err())
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("o2-lm-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_local_plan() {
        let out = tmp("plan");
        let m = out.join("Fotos");
        for d in ["a", "gone/deep", ".git", "keep"] {
            std::fs::create_dir_all(m.join(d)).unwrap();
        }
        for f in [
            "a/x.jpg",
            "a/extra.jpg",
            "gone/deep/g.txt",
            ".git/config",
            ".DS_Store",
            "keep/.hidden",
            "caf\u{e9}.txt",
        ] {
            std::fs::write(m.join(f), b"12345").unwrap();
        }
        let expected = ["Fotos/a/x.jpg", "Fotos/cafe\u{301}.txt", "Fotos/keep"].map(PathBuf::from);
        let plan = plan(&out, Path::new("Fotos"), expected).unwrap();
        let files: Vec<_> = plan.files.iter().map(|e| e.rel.clone()).collect();
        assert_eq!(
            files,
            [
                PathBuf::from("Fotos/a/extra.jpg"),
                PathBuf::from("Fotos/gone/deep/g.txt")
            ]
        );
        assert_eq!(plan.files[0].len, 5);
        // Deepest first; `a` and `keep` are the cloud's.
        assert_eq!(
            plan.dirs,
            [
                PathBuf::from("Fotos/gone/deep"),
                PathBuf::from("Fotos/gone")
            ]
        );
        assert_eq!(plan.local_files, 4);
        // A folder with something kept in it stays.
        std::fs::create_dir_all(m.join("left")).unwrap();
        std::fs::write(m.join("left/.DS_Store"), b"x").unwrap();
        std::fs::write(m.join("left/y.txt"), b"y").unwrap();
        let again = super::plan(
            &out,
            Path::new("Fotos"),
            ["Fotos/a/x.jpg", "Fotos/keep"].map(PathBuf::from),
        )
        .unwrap();
        assert!(again.files.iter().any(|e| e.rel.ends_with("left/y.txt")));
        assert!(
            !again.dirs.iter().any(|d| d.ends_with("left")),
            "{:?}",
            again.dirs
        );
        assert!(again.dirs.iter().any(|d| d.ends_with("gone")));
        // Not there: nothing.
        assert!(plan_is_empty(&out, "Nada"));
        let _ = std::fs::remove_dir_all(&out);
    }

    fn plan_is_empty(out: &Path, mirror: &str) -> bool {
        let p = plan(out, Path::new(mirror), Vec::new()).unwrap();
        p.files.is_empty() && p.dirs.is_empty() && p.local_files == 0
    }

    #[test]
    fn test_limit() {
        let extra = |n: usize| Extra {
            rel: PathBuf::from(format!("f{n}")),
            len: 1,
            mtime: None,
        };
        let plan = |n: usize, local: usize| LocalPlan {
            files: (0..n).map(extra).collect(),
            dirs: Vec::new(),
            local_files: local,
        };
        assert!(limit(&plan(0, 10), 1000, false, 0).is_none());
        assert!(limit(&plan(1, 10), 1000, false, 0)
            .unwrap()
            .contains("no files"));
        assert!(limit(&plan(20, 30), 1000, false, 5).is_none());
        assert!(limit(&plan(21, 30), 1000, false, 5)
            .unwrap()
            .contains("more than half"));
        assert!(limit(&plan(21, 30), 1000, true, 5).is_none());
        assert!(limit(&plan(21, 42), 1000, false, 5).is_none());
        assert!(limit(&plan(11, 100), 10, true, 5)
            .unwrap()
            .contains("--delete-max 11"));
        assert!(limit(&plan(10, 100), 10, true, 5).is_none());
    }

    #[test]
    fn test_move_aside() {
        let out = tmp("move");
        let m = out.join("F");
        std::fs::create_dir_all(m.join("sub")).unwrap();
        std::fs::write(m.join("sub/a.txt"), b"abc").unwrap();
        std::fs::write(m.join("b.txt"), b"b").unwrap();
        let found = plan(&out, Path::new("F"), Vec::new()).unwrap();
        let trash = trash_dir(&out, Path::new("F"));
        assert!(trash.starts_with(m.join(LOCAL_TRASH)));
        assert!(!trash.file_name().unwrap().to_string_lossy().contains(':'));
        // b.txt changes after the plan: it stays.
        std::fs::write(m.join("b.txt"), b"bb").unwrap();
        let moved: Vec<bool> = found
            .files
            .iter()
            .map(|e| move_aside(&out, Path::new("F"), &trash, e).unwrap())
            .collect();
        assert_eq!(moved, [false, true]);
        assert_eq!(std::fs::read(trash.join("sub/a.txt")).unwrap(), b"abc");
        // One already in the trash at that path is never replaced.
        std::fs::write(m.join("sub/a.txt"), b"again").unwrap();
        let again = plan(&out, Path::new("F"), [PathBuf::from("F/b.txt")]).unwrap();
        assert!(move_aside(&out, Path::new("F"), &trash, &again.files[0]).unwrap());
        assert_eq!(std::fs::read(trash.join("sub/a.txt")).unwrap(), b"abc");
        assert_eq!(
            std::fs::read(trash.join("sub/a (2).txt")).unwrap(),
            b"again"
        );
        assert!(m.join("b.txt").exists());
        // The trash is hidden: never part of a plan.
        let again = plan(&out, Path::new("F"), [PathBuf::from("F/b.txt")]).unwrap();
        assert!(again.files.is_empty(), "{:?}", again.files);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn test_free_name() {
        let dir = tmp("free");
        let p = dir.join("a.txt");
        assert_eq!(free_name(&p), p);
        std::fs::write(&p, b"1").unwrap();
        assert_eq!(free_name(&p), dir.join("a (2).txt"));
        std::fs::write(dir.join("a (2).txt"), b"2").unwrap();
        assert_eq!(free_name(&p), dir.join("a (3).txt"));
        std::fs::write(dir.join("noext"), b"").unwrap();
        assert_eq!(free_name(&dir.join("noext")), dir.join("noext (2)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_path_key() {
        assert_eq!(
            path_key(Path::new("a/cafe\u{301}")),
            path_key(Path::new("a/caf\u{e9}"))
        );
        assert_eq!(
            path_key(Path::new("Viaje \u{1f30d}/x")),
            path_key(Path::new("Viaje /x"))
        );
        assert_eq!(
            path_key(Path::new("A/B.JPG")),
            path_key(Path::new("a/b.jpg"))
        );
        assert_ne!(
            path_key(Path::new("a/b.jpg")),
            path_key(Path::new("a/c.jpg"))
        );
    }
}
