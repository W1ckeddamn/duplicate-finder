//! Exact comparison of regular files, independent of their extensions.
use crate::engine::ScanResult;
use crate::job::{ScanContext, Stage};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone)]
pub struct FileRecord {
    pub path: PathBuf,
    pub len: u64,
    modified: SystemTime,
    identity: u64,
}

fn identity(file: &File) -> io::Result<u64> {
    let handle = same_file::Handle::from_file(file.try_clone()?)?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    handle.hash(&mut hash);
    Ok(hash.finish())
}

fn changed() -> io::Error {
    io::Error::other("File changed during comparison; scan again")
}

pub fn snapshot(path: &Path) -> io::Result<FileRecord> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("Not a regular file"));
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    Ok(FileRecord {
        path: path.to_path_buf(),
        len: metadata.len(),
        modified: metadata.modified()?,
        identity: identity(&file)?,
    })
}

impl FileRecord {
    pub fn cache_stamp(&self) -> String {
        format!(
            "{}:{}:{}",
            self.identity,
            self.len,
            self.modified
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )
    }
    pub fn identity_key(&self) -> u64 {
        self.identity
    }

    pub fn validate(&self) -> io::Result<()> {
        self.open().map(drop)
    }

    fn check(&self, file: &File) -> io::Result<()> {
        let metadata = file.metadata()?;
        let current = snapshot(&self.path)?;
        if metadata.len() != self.len
            || metadata.modified()? != self.modified
            || identity(file)? != self.identity
            || current.len != self.len
            || current.modified != self.modified
            || current.identity != self.identity
        {
            return Err(changed());
        }
        Ok(())
    }

    fn open(&self) -> io::Result<File> {
        let file = File::open(&self.path)?;
        self.check(&file)?;
        Ok(file)
    }

    fn hash(&self, ctx: &ScanContext<'_>) -> io::Result<blake3::Hash> {
        if let Some(bytes) = ctx.cached(self, "blake3", 1)
            && let Ok(bytes) = <[u8; 32]>::try_from(bytes)
        {
            return Ok(blake3::Hash::from_bytes(bytes));
        }
        let mut file = self.open()?;
        let mut hasher = blake3::Hasher::new();
        let read = io::copy(
            &mut crate::job::CancellableReader {
                inner: &mut file,
                context: ctx,
            }
            .take(self.len.saturating_add(1)),
            &mut hasher,
        )?;
        self.check(&file)?;
        if read != self.len {
            return Err(changed());
        }
        let hash = hasher.finalize();
        ctx.store(self, "blake3", 1, hash.as_bytes());
        Ok(hash)
    }
}

/// Validate both snapshots and compare bytes, without decoding or trusting hashes.
pub fn equal_records(a: &FileRecord, b: &FileRecord) -> io::Result<bool> {
    equal_records_controlled(a, b, &ScanContext::default())
}

pub fn equal_records_controlled(
    a: &FileRecord,
    b: &FileRecord,
    ctx: &ScanContext<'_>,
) -> io::Result<bool> {
    ctx.check_io()?;
    let mut left = a.open()?;
    let mut right = b.open()?;
    compare_open(a, &mut left, b, &mut right, ctx)
}

/// Compare two already opened and validated files from their current positions,
/// then confirm that neither changed while it was being read.
fn compare_open(
    a: &FileRecord,
    left: &mut File,
    b: &FileRecord,
    right: &mut File,
    ctx: &ScanContext<'_>,
) -> io::Result<bool> {
    let mut left = BufReader::new(left);
    let mut right = BufReader::new(right);
    let mut equal = a.len == b.len;
    let mut remaining = a.len;
    while equal && remaining > 0 {
        ctx.check_io()?;
        let first = left.fill_buf()?;
        let second = right.fill_buf()?;
        let count = first.len().min(second.len()).min(remaining as usize);
        if count == 0 {
            return Err(changed());
        }
        equal = first[..count] == second[..count];
        left.consume(count);
        right.consume(count);
        remaining -= count as u64;
    }
    ctx.check_io()?;
    a.check(left.get_ref())?;
    b.check(right.get_ref())?;
    Ok(equal)
}

pub fn verify_group(paths: &[PathBuf]) -> Result<(), String> {
    let records = paths
        .iter()
        .map(|path| snapshot(path))
        .collect::<io::Result<Vec<_>>>()
        .map_err(|error| format!("Cannot verify group: {error}"))?;
    if let Some(first) = records.first() {
        for other in &records[1..] {
            if !equal_records(first, other).map_err(|error| error.to_string())? {
                return Err("Files no longer match; scan again before deleting.".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn scan(
    root: &Path,
    include: fn(&Path) -> bool,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<ScanResult, String> {
    let notify = |p: crate::job::Progress| {
        if p.stage == Stage::Reading {
            progress(p.done, p.total);
        }
    };
    scan_controlled(
        root,
        include,
        &ScanContext::new(Default::default(), Default::default(), &notify),
    )
}

pub fn scan_controlled(
    root: &Path,
    include: fn(&Path) -> bool,
    ctx: &ScanContext<'_>,
) -> Result<ScanResult, String> {
    let (paths, warnings) = crate::job::inventory(root, include, ctx)?;
    let mut result = scan_paths_controlled(paths, ctx)?;
    result.skipped.extend(warnings);
    ctx.check()?;
    Ok(result)
}

#[cfg(test)]
pub fn scan_paths(paths: Vec<PathBuf>, progress: impl Fn(usize, usize) + Sync) -> ScanResult {
    let notify = |p: crate::job::Progress| {
        if p.stage == Stage::Reading {
            progress(p.done, p.total);
        }
    };
    scan_paths_controlled(
        paths,
        &ScanContext::new(Default::default(), Default::default(), &notify),
    )
    .expect("uncancelled scan")
}

pub fn scan_paths_controlled(
    mut paths: Vec<PathBuf>,
    ctx: &ScanContext<'_>,
) -> Result<ScanResult, String> {
    ctx.check()?;
    paths.sort();
    paths.dedup();
    let mut result = ScanResult::default();
    let mut records: Vec<FileRecord> = Vec::new();
    let mut identities: HashMap<u64, Vec<usize>> = HashMap::new();
    let mut aliases: BTreeMap<usize, Vec<PathBuf>> = BTreeMap::new();
    for path in paths {
        ctx.check()?;
        let record = match snapshot(&path) {
            Ok(record) => record,
            Err(error) => {
                report(&mut result, &path, error);
                continue;
            }
        };
        let candidates = identities.entry(record.identity).or_default();
        // The hash only narrows candidates; actual OS file identity decides equality.
        let existing = candidates
            .iter()
            .copied()
            .find(|&index| same_file::is_same_file(&records[index].path, &path).unwrap_or(false));
        if let Some(index) = existing {
            if fs::canonicalize(&records[index].path).ok() != fs::canonicalize(&path).ok() {
                aliases
                    .entry(index)
                    .or_insert_with(|| vec![records[index].path.clone()])
                    .push(path);
            }
        } else {
            candidates.push(records.len());
            records.push(record);
        }
    }
    let total = records.len();
    let mut sizes: HashMap<u64, usize> = HashMap::new();
    for record in &records {
        *sizes.entry(record.len).or_default() += 1;
    }
    let mut buckets: HashMap<blake3::Hash, Vec<Vec<usize>>> = HashMap::new();
    let mut valid = vec![true; total];
    ctx.report(Stage::Reading, 0, total)?;
    for (index, record) in records.iter().enumerate() {
        ctx.check()?;
        let operation = (|| -> io::Result<()> {
            if sizes[&record.len] == 1 {
                // The snapshot already opened it; a unique size cannot form a group.
                return Ok(());
            }
            let hits = ctx.cache_hits.load(std::sync::atomic::Ordering::Relaxed);
            let hash = record.hash(ctx)?;
            if hits == ctx.cache_hits.load(std::sync::atomic::Ordering::Relaxed) {
                result.hashed += 1;
            }
            let groups = buckets.entry(hash).or_default();
            // Opened once and rewound for each anchor it is compared with.
            let mut opened: Option<File> = None;
            for group in groups.iter_mut() {
                // Open only the anchor here; other members are checked once
                // in the final pass, keeping duplicate-family work linear.
                // An anchor that fails is reported itself instead of the new file.
                let mut anchor = None;
                while let Some(&candidate) = group.first() {
                    if valid[candidate] {
                        match records[candidate].open() {
                            Ok(file) => {
                                anchor = Some(file);
                                break;
                            }
                            Err(error) => {
                                valid[candidate] = false;
                                report(&mut result, &records[candidate].path, error);
                            }
                        }
                    }
                    group.remove(0);
                }
                let Some(mut anchor) = anchor else {
                    continue;
                };
                let file = match opened.as_mut() {
                    Some(file) => {
                        file.seek(SeekFrom::Start(0))?;
                        file
                    }
                    None => opened.insert(record.open()?),
                };
                if compare_open(record, file, &records[group[0]], &mut anchor, ctx)? {
                    group.push(index);
                    return Ok(());
                }
            }
            groups.push(vec![index]);
            Ok(())
        })();
        ctx.check()?;
        if let Err(error) = operation {
            valid[index] = false;
            report(&mut result, &record.path, error);
        }
        ctx.report(Stage::Reading, index + 1, total)?;
    }
    ctx.report(Stage::Comparing, 0, total)?;
    // Recheck early members after processing later files and progress callbacks.
    // Only files that can still appear in a result need it: members of
    // multi-file groups and hard-link anchors.
    let mut grouped = vec![false; total];
    for group in buckets.values().flatten().filter(|group| group.len() > 1) {
        for &index in group {
            grouped[index] = true;
        }
    }
    for &index in aliases.keys() {
        grouped[index] = true;
    }
    for (index, record) in records.iter().enumerate() {
        ctx.check()?;
        if valid[index]
            && grouped[index]
            && let Err(error) = record.open()
        {
            valid[index] = false;
            report(&mut result, &record.path, error);
        }
    }
    for groups in buckets.into_values() {
        ctx.check()?;
        for group in groups {
            let paths: Vec<_> = group
                .into_iter()
                .filter(|&index| valid[index])
                .map(|index| records[index].path.clone())
                .collect();
            if paths.len() > 1 {
                result.groups.push(paths);
            }
        }
    }
    for (index, paths) in aliases {
        ctx.check()?;
        if valid[index] {
            let paths = validate_aliases(&records[index].path, paths, ctx)?;
            if paths.len() > 1 {
                result.hard_links.push(paths);
            }
        }
    }
    result.groups.sort();
    result.scanned = valid.into_iter().filter(|&value| value).count();
    ctx.report(Stage::Comparing, total, total)?;
    Ok(result)
}

fn validate_aliases(
    anchor: &Path,
    paths: Vec<PathBuf>,
    ctx: &ScanContext<'_>,
) -> Result<Vec<PathBuf>, String> {
    let total = paths.len();
    let mut valid = Vec::new();
    ctx.report(Stage::Comparing, 0, total)?;
    for (index, path) in paths.into_iter().enumerate() {
        ctx.check()?;
        if same_file::is_same_file(anchor, &path).unwrap_or(false) {
            valid.push(path);
        }
        ctx.report(Stage::Comparing, index + 1, total)?;
    }
    Ok(valid)
}

fn report(result: &mut ScanResult, path: &Path, error: io::Error) {
    result.skipped.push(format!("{}: {error}", path.display()));
    result.failed_paths.push(path.to_path_buf());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn cancellation_during_alias_validation_stops_the_family() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        fs::write(&a, b"same").unwrap();
        let b = dir.path().join("b");
        fs::hard_link(&a, &b).unwrap();
        let cancel = crate::job::CancelToken::default();
        let copy = cancel.clone();
        let notify = |event: crate::job::Progress| {
            if event.done == 1 {
                copy.cancel();
            }
        };
        let ctx = ScanContext::new(Default::default(), cancel, &notify);
        assert!(validate_aliases(&a, vec![a.clone(), b], &ctx).is_err());
    }
    #[test]
    fn controlled_exact_scan_discards_results_after_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), b"same").unwrap();
        fs::write(dir.path().join("b"), b"same").unwrap();
        let cancel = crate::job::CancelToken::default();
        let copy = cancel.clone();
        let notify = |p: crate::job::Progress| {
            if p.stage == Stage::Reading && p.done == 1 {
                copy.cancel();
            }
        };
        let context = ScanContext::new(Default::default(), cancel, &notify);
        assert!(scan_controlled(dir.path(), |_| true, &context).is_err());
    }

    #[test]
    fn includes_arbitrary_extensions_empty_files_and_checks_equal_size_bytes() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("a.bin", b"alpha".as_slice()),
            ("b", b"alpha"),
            ("c.pdf", b"other"),
            ("d.empty", b""),
            ("e", b""),
            ("unique", b"unique size"),
        ] {
            fs::write(dir.path().join(name), bytes).unwrap();
        }
        let result = scan(dir.path(), |_| true, |_, _| {}).unwrap();
        assert_eq!(result.scanned, 6);
        assert_eq!(result.hashed, 5, "unique-size files must not be hashed");
        assert_eq!(
            result.groups,
            vec![
                vec![dir.path().join("a.bin"), dir.path().join("b")],
                vec![dir.path().join("d.empty"), dir.path().join("e")],
            ]
        );
        assert!(result.skipped.is_empty());
    }

    #[test]
    fn hard_links_and_repeated_paths_are_not_independent_copies() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let c = dir.path().join("c");
        fs::write(&a, b"same").unwrap();
        fs::hard_link(&a, &b).unwrap();
        fs::write(&c, b"same").unwrap();
        let result = scan_paths(vec![c.clone(), b.clone(), a.clone(), a.clone()], |_, _| {});
        assert_eq!(result.groups, vec![vec![a.clone(), c]]);
        assert_eq!(result.hard_links, vec![vec![a, b]]);
        assert_eq!(result.scanned, 2);
    }

    #[test]
    fn changed_or_removed_files_after_inventory_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let c = dir.path().join("c");
        for path in [&a, &b, &c] {
            fs::write(path, b"same").unwrap();
        }
        let result = scan_paths(vec![a.clone(), b.clone(), c.clone()], |done, _| {
            if done == 0 {
                fs::write(&b, b"changed-size").unwrap();
                fs::remove_file(&c).unwrap();
            }
        });
        assert!(result.groups.is_empty());
        assert_eq!(result.skipped.len(), 2);
        assert_eq!(result.scanned, 1);
        assert!(a.exists());
    }

    #[test]
    fn unique_size_files_are_not_reopened_after_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let unique = dir.path().join("unique");
        fs::write(&a, b"same").unwrap();
        fs::write(&b, b"same").unwrap();
        fs::write(&unique, b"a different size").unwrap();
        let result = scan_paths(vec![a.clone(), b.clone(), unique.clone()], |done, _| {
            if done == 0 && unique.exists() {
                fs::remove_file(&unique).unwrap();
            }
        });
        // A unique size cannot form a group, so its later removal is irrelevant.
        assert_eq!(result.groups, vec![vec![a, b]]);
        assert!(result.skipped.is_empty(), "{:?}", result.skipped);
        assert_eq!(result.hashed, 2);
    }

    #[test]
    fn missing_input_is_a_warning_and_missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let result = scan_paths(vec![dir.path().join("missing")], |_, _| {});
        assert_eq!(result.skipped.len(), 1);
        assert!(scan(&dir.path().join("missing"), |_| true, |_, _| {}).is_err());
    }

    #[test]
    fn changing_an_early_anchor_does_not_hide_later_stable_copies() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let c = dir.path().join("c");
        for path in [&a, &b, &c] {
            fs::write(path, b"same").unwrap();
        }
        let result = scan_paths(vec![a.clone(), b.clone(), c.clone()], |done, _| {
            if done == 1 {
                fs::remove_file(&a).unwrap();
            }
        });
        assert_eq!(result.groups, vec![vec![b, c]]);
        assert_eq!(result.scanned, 2);
        assert_eq!(result.skipped.len(), 1);
    }

    #[test]
    fn group_reverification_rejects_equal_size_edits_before_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::write(&a, b"same").unwrap();
        fs::write(&b, b"same").unwrap();
        let result = scan(dir.path(), |_| true, |_, _| {}).unwrap();
        assert!(verify_group(&result.groups[0]).is_ok());
        fs::write(&b, b"edit").unwrap();
        assert!(verify_group(&result.groups[0]).is_err());
        assert!(a.exists() && b.exists());
    }

    #[cfg(windows)]
    #[test]
    fn locked_file_is_a_warning_instead_of_an_empty_duplicate() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        fs::write(&a, b"same").unwrap();
        fs::write(dir.path().join("b"), b"same").unwrap();
        let _lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&a)
            .unwrap();
        let result = scan(dir.path(), |_| true, |_, _| {}).unwrap();
        assert!(result.groups.is_empty());
        assert_eq!(result.skipped.len(), 1);
    }

    #[test]
    fn byte_comparison_catches_differences_past_buffer_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = vec![1_u8; 100_000];
        fs::write(dir.path().join("a"), &bytes).unwrap();
        fs::write(dir.path().join("b"), &bytes).unwrap();
        bytes[90_000] = 2;
        fs::write(dir.path().join("c"), &bytes).unwrap();
        let result = scan(dir.path(), |_| true, |_, _| {}).unwrap();
        assert_eq!(
            result.groups,
            vec![vec![dir.path().join("a"), dir.path().join("b")]]
        );
    }
}
