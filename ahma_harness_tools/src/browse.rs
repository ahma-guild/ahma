//! What a person browsing a workspace is shown (SPEC R26.7): one folder at a
//! time, files found by name, and a whole text file.
//!
//! These are not the model's `list_dir`, `file_search` and `read_file`. Those
//! answer a model, which pages through numbered lines and may want to see a
//! hidden file. These answer a panel a person looks at: what `.gitignore`
//! leaves out and what is hidden is not listed, a listing is capped and says
//! when it was cut, and a document comes back whole, as it is on disk, or not
//! at all.
//!
//! Every path is canonicalized and must be inside a scope, like every other
//! function in this crate, and must be `root` or inside it as well: the
//! scopes of a session include its temp directory and granted folders, and a
//! panel rooted at the workspace must not follow a link out of it. Below
//! `root`, what a listing leaves out is not opened by naming it either.
//!
//! All of it blocks (the walker is synchronous): call it from
//! `spawn_blocking`.

use super::{DirEntryInfo, is_binary};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Most entries one listing returns.
pub const LISTING_MAX: usize = 2000;
/// Most files a search by name returns.
pub const FIND_MAX: usize = 50;
/// The largest file returned as a document.
pub const DOCUMENT_MAX_BYTES: u64 = 1024 * 1024;
/// Entries looked at before a listing or a search gives up and says it was
/// cut: a folder of a million files must not be read to the end to show 2000.
const WALK_MAX: usize = 200_000;

/// One folder, or the files a search found.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Listing {
    /// The folder listed or searched, canonical.
    pub path: String,
    /// Folders first, then files, by name. For a search: files only, each
    /// named by its path below `path` with `/` between the parts, best first.
    pub entries: Vec<DirEntryInfo>,
    /// There is more than `entries` holds.
    pub truncated: bool,
}

/// Whether a walk from `root` reaches `target`: nothing on the way to it, and
/// not `target` itself, is hidden or left out by `.gitignore`. Both are
/// canonical, and `target` is below `root`.
///
/// The walk descends only along the way to `target`, so it reads one folder
/// per level; it is the listing's own walker, so the two cannot disagree
/// about what is shown.
fn is_shown(root: &Path, target: &Path) -> bool {
    let on_the_way = target.to_path_buf();
    ignore::WalkBuilder::new(root)
        .filter_entry(move |entry| on_the_way.starts_with(entry.path()))
        .build()
        .flatten()
        .any(|entry| entry.path() == target)
}

/// `path`, canonical, if a panel rooted at `root` may show it: it is inside a
/// scope, it is `root` or below it once links are followed, and the listing
/// that leads to it would show it.
fn locate(scopes: &[PathBuf], root: &Path, path: &Path) -> Result<PathBuf> {
    let canonical = super::validate_path_in_scopes_sync(path, scopes)?;
    let root = std::fs::canonicalize(root)
        .with_context(|| format!("Failed to canonicalize root: {}", root.display()))?;
    if !canonical.starts_with(&root) {
        bail!(
            "Path '{}' is outside {}",
            canonical.display(),
            root.display()
        );
    }
    if !canonical.exists() {
        bail!("{} does not exist", canonical.display());
    }
    if canonical != root && !is_shown(&root, &canonical) {
        bail!(
            "{} is not shown: it is hidden, or left out by .gitignore",
            canonical.display()
        );
    }
    Ok(canonical)
}

/// The folder `path`, canonical, if a panel rooted at `root` may show it.
fn locate_folder(scopes: &[PathBuf], root: &Path, path: &Path) -> Result<PathBuf> {
    let dir = locate(scopes, root, path)?;
    if !dir.is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    Ok(dir)
}

/// The entries of the folder `path`, one level, as a person browsing sees
/// them: `.gitignore` respected, hidden entries left out, folders first, at
/// most [`LISTING_MAX`].
pub fn list_folder(scopes: &[PathBuf], root: &Path, path: &Path) -> Result<Listing> {
    let dir = locate_folder(scopes, root, path)?;
    let mut entries = Vec::new();
    let mut truncated = false;
    let walk = ignore::WalkBuilder::new(&dir).max_depth(Some(1)).build();
    for entry in walk.flatten().filter(|entry| entry.depth() > 0) {
        if entries.len() == WALK_MAX {
            truncated = true;
            break;
        }
        // Read through a link, so a linked folder shows as a folder; opening
        // it is checked again, and refused if it leaves the root.
        let meta = std::fs::metadata(entry.path()).ok();
        entries.push(DirEntryInfo {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: meta.as_ref().is_some_and(|m| m.is_dir()),
            size_bytes: meta.filter(|m| m.is_file()).map_or(0, |m| m.len()),
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    if entries.len() > LISTING_MAX {
        entries.truncate(LISTING_MAX);
        truncated = true;
    }
    Ok(Listing {
        path: dir.display().to_string(),
        entries,
        truncated,
    })
}

/// Files below `base` whose path contains every word of `query`, whatever the
/// case: a match in the file's own name first, then the shorter path, at most
/// [`FIND_MAX`]. `.gitignore` respected, hidden files left out.
pub fn find_files(scopes: &[PathBuf], root: &Path, base: &Path, query: &str) -> Result<Listing> {
    let base = locate_folder(scopes, root, base)?;
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    // (the words are not all in the file's own name, path length, path)
    let mut hits: Vec<(bool, usize, String)> = Vec::new();
    let mut truncated = false;
    for (seen, path) in super::walk_files(&base).enumerate() {
        if seen == WALK_MAX {
            truncated = true;
            break;
        }
        let below: Vec<_> = path
            .strip_prefix(&base)
            .unwrap_or(&path)
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect();
        let shown = below.join("/");
        let lower = shown.to_lowercase();
        if !words.iter().all(|word| lower.contains(word)) {
            continue;
        }
        let name = lower.rsplit('/').next().unwrap_or(&lower);
        let in_name = words.iter().all(|word| name.contains(word));
        hits.push((!in_name, shown.len(), shown));
    }
    hits.sort();
    if hits.len() > FIND_MAX {
        hits.truncate(FIND_MAX);
        truncated = true;
    }
    let entries = hits
        .into_iter()
        .map(|(_, _, shown)| DirEntryInfo {
            size_bytes: std::fs::metadata(base.join(&shown)).map_or(0, |m| m.len()),
            name: shown,
            is_dir: false,
        })
        .collect();
    Ok(Listing {
        path: base.display().to_string(),
        entries,
        truncated,
    })
}

fn too_large(path: &Path, bytes: u64) -> anyhow::Error {
    anyhow::anyhow!(
        "{} is too large to show: {bytes} bytes, and a document may be up to {DOCUMENT_MAX_BYTES}",
        path.display()
    )
}

/// The whole text of `path`, exactly as it is on disk. A file larger than
/// [`DOCUMENT_MAX_BYTES`], a binary file and a folder are refused, each with
/// what it is.
///
pub fn read_document(scopes: &[PathBuf], root: &Path, path: &Path) -> Result<String> {
    use std::io::Read;

    let file = locate(scopes, root, path)?;
    let failed = || format!("Failed to read file: {}", file.display());
    let meta = std::fs::metadata(&file).with_context(failed)?;
    if !meta.is_file() {
        bail!("{} is not a file", file.display());
    }
    if meta.len() > DOCUMENT_MAX_BYTES {
        return Err(too_large(&file, meta.len()));
    }
    // Read one byte past the limit, never more: the file may have grown
    // since its size was read.
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(&file)
        .with_context(failed)?
        .take(DOCUMENT_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(failed)?;
    if bytes.len() as u64 > DOCUMENT_MAX_BYTES {
        return Err(too_large(&file, bytes.len() as u64));
    }
    if is_binary(&bytes) {
        bail!(
            "{} is not text ({} bytes); not shown",
            file.display(),
            bytes.len()
        );
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A workspace that is a git repository (so `.gitignore` applies), with a
    /// folder, visible files, a hidden file and an ignored folder.
    fn workspace() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap().join("ws");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join(".gitignore"), "target/\n*.tmp\n").unwrap();
        fs::write(root.join(".env"), "SECRET=1").unwrap();
        fs::write(root.join("README.md"), "# Title\n\nText.\n").unwrap();
        fs::write(root.join("notes.tmp"), "scratch").unwrap();
        fs::write(root.join("Zeta.md"), "z").unwrap();
        fs::write(root.join("docs/guide.md"), "guide").unwrap();
        fs::write(root.join("docs/.draft.md"), "draft").unwrap();
        fs::write(root.join("target/debug/out.md"), "built").unwrap();
        (dir, root)
    }

    fn names(listing: &Listing) -> Vec<&str> {
        listing.entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn a_folder_lists_what_a_person_browsing_should_see() {
        let (_dir, root) = workspace();
        let scopes = [root.clone()];
        let listing = list_folder(&scopes, &root, &root).unwrap();
        assert_eq!(listing.path, root.display().to_string());
        assert_eq!(
            names(&listing),
            ["docs", "README.md", "Zeta.md"],
            "folders first, then names; nothing hidden, nothing .gitignore leaves out"
        );
        assert!(listing.entries[0].is_dir);
        assert!(!listing.entries[1].is_dir);
        assert_eq!(listing.entries[1].size_bytes, 15);
        assert!(!listing.truncated);

        let docs = list_folder(&scopes, &root, &root.join("docs")).unwrap();
        assert_eq!(names(&docs), ["guide.md"]);
    }

    #[test]
    fn a_long_folder_is_cut_and_says_so() {
        let (_dir, root) = workspace();
        let scopes = [root.clone()];
        let many = root.join("many");
        fs::create_dir_all(&many).unwrap();
        for i in 0..LISTING_MAX + 5 {
            fs::write(many.join(format!("f{i:05}.txt")), "").unwrap();
        }
        let listing = list_folder(&scopes, &root, &many).unwrap();
        assert_eq!(listing.entries.len(), LISTING_MAX);
        assert!(listing.truncated);
        assert_eq!(listing.entries[0].name, "f00000.txt");
    }

    #[test]
    fn a_folder_outside_the_scope_or_the_root_is_refused() {
        let (dir, root) = workspace();
        let scopes = [root.clone()];
        let outside = fs::canonicalize(dir.path()).unwrap().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.md"), "secret").unwrap();

        let err = list_folder(&scopes, &root, &outside).unwrap_err();
        assert!(err.to_string().contains("outside"), "{err}");

        // In a scope (a granted folder, the temp directory) is not enough: the
        // panel is rooted at the workspace.
        let scopes = [root.clone(), outside.clone()];
        let err = list_folder(&scopes, &root, &outside).unwrap_err();
        assert!(err.to_string().contains("outside"), "{err}");
        assert!(
            list_folder(&scopes, &outside, &outside).is_ok(),
            "rooted there, it is listed"
        );

        let err = list_folder(&scopes, &root, &root.join("README.md")).unwrap_err();
        assert!(err.to_string().contains("not a folder"), "{err}");
        let err = list_folder(&scopes, &root, &root.join("nope")).unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_root_is_not_followed() {
        let (dir, root) = workspace();
        let outside = fs::canonicalize(dir.path()).unwrap().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.md"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("way-out")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.md"), root.join("leak.md")).unwrap();

        let scopes = [root.clone(), outside.clone()];
        assert!(list_folder(&scopes, &root, &root.join("way-out")).is_err());
        let err = read_document(&scopes, &root, &root.join("leak.md")).unwrap_err();
        assert!(err.to_string().contains("outside"), "{err}");
    }

    /// "No hidden files read": what a listing leaves out cannot be opened
    /// by naming it either, and neither can anything below it.
    #[test]
    fn what_a_listing_would_not_show_is_not_opened() {
        let (_dir, root) = workspace();
        let scopes = [root.clone()];
        fs::create_dir_all(root.join(".secrets/deep")).unwrap();
        fs::write(root.join(".secrets/deep/plain.md"), "key").unwrap();

        for unseen in [
            ".env",
            "docs/.draft.md",
            ".secrets/deep/plain.md",
            "notes.tmp",
            "target/debug/out.md",
        ] {
            let err = read_document(&scopes, &root, &root.join(unseen)).unwrap_err();
            assert!(err.to_string().contains("not shown"), "{unseen}: {err}");
        }
        for unseen in [
            ".git",
            ".secrets",
            ".secrets/deep",
            "target",
            "target/debug",
        ] {
            let err = list_folder(&scopes, &root, &root.join(unseen)).unwrap_err();
            assert!(err.to_string().contains("not shown"), "{unseen}: {err}");
            let err = find_files(&scopes, &root, &root.join(unseen), "").unwrap_err();
            assert!(err.to_string().contains("not shown"), "{unseen}: {err}");
        }
        // The root itself is what the person chose to work in, hidden or not.
        let hidden_root = root.join(".secrets");
        let scopes = [hidden_root.clone()];
        assert!(list_folder(&scopes, &hidden_root, &hidden_root).is_ok());
        assert_eq!(
            read_document(&scopes, &hidden_root, &hidden_root.join("deep/plain.md")).unwrap(),
            "key"
        );
    }

    #[test]
    fn files_are_found_by_name_best_first() {
        let (_dir, root) = workspace();
        let scopes = [root.clone()];
        fs::create_dir_all(root.join("src/guide")).unwrap();
        fs::write(root.join("src/guide/mod.rs"), "").unwrap();
        fs::write(root.join("src/Guide.rs"), "").unwrap();

        let found = find_files(&scopes, &root, &root, "GUIDE").unwrap();
        assert_eq!(
            names(&found),
            ["src/Guide.rs", "docs/guide.md", "src/guide/mod.rs"],
            "a match in the file's own name first, the shorter path first among those"
        );
        assert!(found.entries.iter().all(|e| !e.is_dir));

        let both = find_files(&scopes, &root, &root, "docs md").unwrap();
        assert_eq!(names(&both), ["docs/guide.md"], "every word must be there");

        let hidden = find_files(&scopes, &root, &root, "env").unwrap();
        assert!(hidden.entries.is_empty(), "a hidden file is not found");
        let ignored = find_files(&scopes, &root, &root, "out.md").unwrap();
        assert!(ignored.entries.is_empty(), "nor one .gitignore leaves out");

        let all = find_files(&scopes, &root, &root, "  ").unwrap();
        assert!(names(&all).contains(&"README.md"), "no words: every file");
    }

    #[test]
    fn a_search_is_cut_and_says_so() {
        let (_dir, root) = workspace();
        let scopes = [root.clone()];
        for i in 0..FIND_MAX + 3 {
            fs::write(root.join(format!("hit{i:03}.txt")), "").unwrap();
        }
        let found = find_files(&scopes, &root, &root, "hit").unwrap();
        assert_eq!(found.entries.len(), FIND_MAX);
        assert!(found.truncated);
    }

    #[test]
    fn a_document_is_the_file_as_it_is() {
        let (_dir, root) = workspace();
        let scopes = [root.clone()];
        let text = "# Title\r\n\r\n| a | b |\r\n".to_string() + &"x".repeat(5000) + "\n";
        fs::write(root.join("doc.md"), &text).unwrap();
        let read = read_document(&scopes, &root, &root.join("doc.md")).unwrap();
        assert_eq!(read, text, "no line numbers, no cut lines, line ends kept");

        fs::write(root.join("empty.md"), "").unwrap();
        let empty = read_document(&scopes, &root, &root.join("empty.md")).unwrap();
        assert_eq!(empty, "");
    }

    #[test]
    fn a_document_too_large_binary_or_not_a_file_is_refused() {
        let (_dir, root) = workspace();
        let scopes = [root.clone()];

        fs::write(
            root.join("at-limit.md"),
            vec![b'a'; DOCUMENT_MAX_BYTES as usize],
        )
        .unwrap();
        assert!(read_document(&scopes, &root, &root.join("at-limit.md")).is_ok());

        fs::write(
            root.join("big.md"),
            vec![b'a'; DOCUMENT_MAX_BYTES as usize + 1],
        )
        .unwrap();
        let err = read_document(&scopes, &root, &root.join("big.md")).unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");

        fs::write(root.join("image.md"), [0x89, b'P', 0, 1, 2]).unwrap();
        let err = read_document(&scopes, &root, &root.join("image.md")).unwrap_err();
        assert!(err.to_string().contains("not text"), "{err}");

        let err = read_document(&scopes, &root, &root.join("docs")).unwrap_err();
        assert!(err.to_string().contains("not a file"), "{err}");

        let err = read_document(&scopes, &root, &root.join("missing.md")).unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
    }
}
