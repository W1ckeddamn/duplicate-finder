//! Read-only comparison reports. No filesystem mutations are performed here.
use crate::exact;
use crate::job::{ScanContext, Stage};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComparisonMode {
    RelativePath,
    Content,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Identical,
    Changed,
    LeftOnly,
    RightOnly,
    SameFile,
    Error,
}

impl Status {
    pub fn code(self) -> &'static str {
        match self {
            Self::Identical => "identical",
            Self::Changed => "changed",
            Self::LeftOnly => "left_only",
            Self::RightOnly => "right_only",
            Self::SameFile => "same_file",
            Self::Error => "error",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Identical => "Одинаковое содержимое",
            Self::Changed => "Разное содержимое",
            Self::LeftOnly => "Только слева / в эталоне",
            Self::RightOnly => "Только справа",
            Self::SameFile => "Один физический файл",
            Self::Error => "Ошибка проверки",
        }
    }
}

pub struct Row {
    pub left: Option<PathBuf>,
    pub right: Option<PathBuf>,
    pub status: Status,
}

#[derive(Default)]
pub struct ComparisonResult {
    pub rows: Vec<Row>,
    pub skipped: Vec<String>,
}

#[cfg(test)]
pub fn compare(
    left: &Path,
    right: &Path,
    mode: ComparisonMode,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<ComparisonResult, String> {
    let notify = |p: crate::job::Progress| {
        if p.stage
            == (if mode == ComparisonMode::RelativePath {
                Stage::Comparing
            } else {
                Stage::Reading
            })
        {
            progress(p.done, p.total);
        }
    };
    compare_controlled(
        left,
        right,
        mode,
        &ScanContext::new(Default::default(), Default::default(), &notify),
    )
}

pub fn compare_controlled(
    left: &Path,
    right: &Path,
    mode: ComparisonMode,
    ctx: &ScanContext<'_>,
) -> Result<ComparisonResult, String> {
    ctx.check()?;
    let left = left.canonicalize().map_err(|e| e.to_string())?;
    let right = right.canonicalize().map_err(|e| e.to_string())?;
    let (left_paths, left_warnings) = crate::job::inventory(&left, |_| true, ctx)?;
    let (right_paths, right_warnings) = crate::job::inventory(&right, |_| true, ctx)?;
    let incomplete = !left_warnings.is_empty() || !right_warnings.is_empty();
    let mut result = match mode {
        ComparisonMode::RelativePath => {
            relative(&left, &right, left_paths, right_paths, incomplete, ctx)?
        }
        ComparisonMode::Content => content(left_paths, right_paths, incomplete, ctx)?,
    };
    result.skipped.extend(left_warnings);
    result.skipped.extend(right_warnings);
    ctx.check()?;
    Ok(result)
}

#[cfg(test)]
pub fn find_reference(
    reference: &Path,
    collection: &Path,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<ComparisonResult, String> {
    let notify = |p: crate::job::Progress| {
        if p.stage == Stage::Reading {
            progress(p.done, p.total);
        }
    };
    find_reference_controlled(
        reference,
        collection,
        &ScanContext::new(Default::default(), Default::default(), &notify),
    )
}

pub fn find_reference_controlled(
    reference: &Path,
    collection: &Path,
    ctx: &ScanContext<'_>,
) -> Result<ComparisonResult, String> {
    ctx.check()?;
    if std::fs::symlink_metadata(reference)
        .map_err(|e| e.to_string())?
        .file_type()
        .is_symlink()
    {
        return Err("Reference must be a regular file or folder, not a symbolic link".into());
    }
    let reference = reference.canonicalize().map_err(|e| e.to_string())?;
    let collection = collection.canonicalize().map_err(|e| e.to_string())?;
    let (sources, source_warnings) = if reference.is_dir() {
        crate::job::inventory(&reference, |_| true, ctx)?
    } else {
        let record = exact::snapshot(&reference).map_err(|e| e.to_string())?;
        if !ctx.options.includes_file(
            reference.parent().unwrap_or(&reference),
            &reference,
            record.len,
        ) {
            return Err("Reference is excluded by the current filters".into());
        }
        (vec![reference], Vec::new())
    };
    let (mut targets, target_warnings) = crate::job::inventory(&collection, |_| true, ctx)?;
    // Exclude all reference identities, including aliases of other members.
    let mut source_ids: BTreeMap<u64, Vec<&PathBuf>> = BTreeMap::new();
    for source in &sources {
        ctx.check()?;
        if let Ok(record) = exact::snapshot(source) {
            source_ids
                .entry(record.identity_key())
                .or_default()
                .push(source);
        }
    }
    targets.retain(|path| {
        if ctx.cancel.is_cancelled() {
            return false;
        }
        let Ok(record) = exact::snapshot(path) else {
            return true;
        };
        !source_ids
            .get(&record.identity_key())
            .is_some_and(|sources| {
                sources
                    .iter()
                    .any(|source| same_file::is_same_file(source, path).unwrap_or(false))
            })
    });
    ctx.check()?;
    let mut result = content(
        sources,
        targets,
        !source_warnings.is_empty() || !target_warnings.is_empty(),
        ctx,
    )?;
    result
        .rows
        .retain(|row| row.status != Status::SameFile && row.status != Status::RightOnly);
    result.skipped.extend(source_warnings);
    result.skipped.extend(target_warnings);
    ctx.check()?;
    Ok(result)
}

fn relative(
    left_root: &Path,
    right_root: &Path,
    left: Vec<PathBuf>,
    right: Vec<PathBuf>,
    incomplete: bool,
    ctx: &ScanContext<'_>,
) -> Result<ComparisonResult, String> {
    let inventory = |paths: Vec<PathBuf>, root: &Path| -> Result<BTreeMap<PathBuf, _>, String> {
        let mut records = BTreeMap::new();
        for path in paths {
            ctx.check()?;
            let key = path
                .strip_prefix(root)
                .expect("inventory under root")
                .to_path_buf();
            let record = exact::snapshot(&path);
            records.insert(key, (path, record));
        }
        Ok(records)
    };
    let left = inventory(left, left_root)?;
    let right = inventory(right, right_root)?;
    let keys: BTreeSet<_> = left.keys().chain(right.keys()).collect();
    let mut result = ComparisonResult::default();
    ctx.report(Stage::Comparing, 0, keys.len())?;
    for (index, key) in keys.iter().enumerate() {
        let a = left.get(*key);
        let b = right.get(*key);
        ctx.check()?;
        let checked = (|| -> Result<Status, String> {
            fn record(
                entry: Option<&(PathBuf, Result<exact::FileRecord, std::io::Error>)>,
            ) -> Result<Option<&exact::FileRecord>, String> {
                entry
                    .map(|(_, record)| record.as_ref().map_err(|e| e.to_string()))
                    .transpose()
            }
            let first = record(a)?;
            let second = record(b)?;
            match (first, second) {
                (Some(a), Some(b)) => {
                    let equal =
                        exact::equal_records_controlled(a, b, ctx).map_err(|e| e.to_string())?;
                    if same_file::is_same_file(&a.path, &b.path).map_err(|e| e.to_string())? {
                        Ok(Status::SameFile)
                    } else if equal {
                        Ok(Status::Identical)
                    } else {
                        Ok(Status::Changed)
                    }
                }
                (Some(a), None) | (None, Some(a)) => {
                    a.validate().map_err(|e| e.to_string())?;
                    if incomplete {
                        return Err(
                            "Folder inventory is incomplete; absence cannot be confirmed".into(),
                        );
                    }
                    Ok(if first.is_some() {
                        Status::LeftOnly
                    } else {
                        Status::RightOnly
                    })
                }
                _ => unreachable!(),
            }
        })();
        ctx.check()?;
        let status = match checked {
            Ok(status) => status,
            Err(error) => {
                result.skipped.push(format!("{}: {error}", key.display()));
                Status::Error
            }
        };
        result.rows.push(Row {
            left: a.map(|(path, _)| path.clone()),
            right: b.map(|(path, _)| path.clone()),
            status,
        });
        ctx.report(Stage::Comparing, index + 1, keys.len())?;
    }
    for (row, key) in result.rows.iter_mut().zip(keys) {
        ctx.check()?;
        if row.status == Status::Error {
            continue;
        }
        for entry in [left.get(key), right.get(key)].into_iter().flatten() {
            if let Ok(record) = &entry.1
                && let Err(error) = record.validate()
            {
                result
                    .skipped
                    .push(format!("{}: {error}", record.path.display()));
                row.status = Status::Error;
                break;
            }
        }
    }
    ctx.check()?;
    Ok(result)
}

fn content(
    left: Vec<PathBuf>,
    right: Vec<PathBuf>,
    incomplete: bool,
    ctx: &ScanContext<'_>,
) -> Result<ComparisonResult, String> {
    let scan = exact::scan_paths_controlled(left.iter().chain(&right).cloned().collect(), ctx)?;
    ctx.report(Stage::Comparing, 0, left.len() + right.len())?;
    let mut result = ComparisonResult {
        rows: Vec::new(),
        skipped: scan.skipped,
    };
    let failed: HashSet<_> = scan.failed_paths.into_iter().collect();
    let incomplete = incomplete || !failed.is_empty();
    let mut families = scan.groups;
    // Expand representative paths back to aliases for cross-folder reporting.
    for aliases in scan.hard_links {
        ctx.check()?;
        if let Some(group) = families
            .iter_mut()
            .find(|group| group.contains(&aliases[0]))
        {
            group.extend(aliases.into_iter().skip(1));
        } else {
            families.push(aliases);
        }
    }
    let left_set: HashSet<_> = left.iter().collect();
    let right_set: HashSet<_> = right.iter().collect();
    for path in left_set.intersection(&right_set) {
        ctx.check()?;
        if !failed.contains(*path) && !families.iter().any(|group| group.contains(path)) {
            families.push(vec![(**path).clone()]);
        }
    }
    let mut matched_left = HashSet::new();
    let mut matched_right = HashSet::new();
    for family in families {
        ctx.check()?;
        let sources: Vec<_> = family.iter().filter(|p| left_set.contains(p)).collect();
        let targets: Vec<_> = family.iter().filter(|p| right_set.contains(p)).collect();
        for a in &sources {
            for b in &targets {
                ctx.check()?;
                let checked = (|| -> std::io::Result<Status> {
                    let first = exact::snapshot(a)?;
                    let second = exact::snapshot(b)?;
                    if !exact::equal_records_controlled(&first, &second, ctx)? {
                        return Err(std::io::Error::other("Files changed; scan again"));
                    }
                    Ok(if same_file::is_same_file(a, b)? {
                        Status::SameFile
                    } else {
                        Status::Identical
                    })
                })();
                ctx.check()?;
                let status = match checked {
                    Ok(status) => status,
                    Err(error) => {
                        result
                            .skipped
                            .push(format!("{} / {}: {error}", a.display(), b.display()));
                        Status::Error
                    }
                };
                matched_left.insert((*a).clone());
                matched_right.insert((*b).clone());
                result.rows.push(Row {
                    left: Some((*a).clone()),
                    right: Some((*b).clone()),
                    status,
                });
            }
        }
    }
    for (paths, matched, status, is_left) in [
        (&left, &matched_left, Status::LeftOnly, true),
        (&right, &matched_right, Status::RightOnly, false),
    ] {
        ctx.check()?;
        for path in paths.iter().filter(|path| !matched.contains(*path)) {
            ctx.check()?;
            result.rows.push(Row {
                left: is_left.then(|| path.clone()),
                right: (!is_left).then(|| path.clone()),
                status: if failed.contains(path) || incomplete {
                    Status::Error
                } else {
                    status
                },
            });
        }
    }
    result
        .rows
        .sort_by(|a, b| (&a.left, &a.right).cmp(&(&b.left, &b.right)));
    ctx.report(
        Stage::Comparing,
        left.len() + right.len(),
        left.len() + right.len(),
    )?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn report_cancellation_never_returns_partial_success() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        write(left.path(), "a", b"same");
        write(right.path(), "a", b"same");
        for mode in [ComparisonMode::RelativePath, ComparisonMode::Content] {
            let cancel = crate::job::CancelToken::default();
            let copy = cancel.clone();
            let notify = |p: crate::job::Progress| {
                if p.stage == Stage::Comparing {
                    copy.cancel();
                }
            };
            let ctx = ScanContext::new(Default::default(), cancel, &notify);
            assert!(compare_controlled(left.path(), right.path(), mode, &ctx).is_err());
        }
    }
    fn write(root: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn relative_paths_distinguish_changed_missing_and_identical_files() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        write(left.path(), "nested/same", b"same");
        write(right.path(), "nested/same", b"same");
        write(left.path(), "changed", b"left");
        write(right.path(), "changed", b"nope");
        write(left.path(), "only_left", b"left");
        write(right.path(), "only_right", b"right");
        let result = compare(
            left.path(),
            right.path(),
            ComparisonMode::RelativePath,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(
            result.rows.iter().map(|r| r.status).collect::<Vec<_>>(),
            vec![
                Status::Changed,
                Status::Identical,
                Status::LeftOnly,
                Status::RightOnly
            ]
        );
        assert!(result.skipped.is_empty());
    }

    #[test]
    fn content_finds_renamed_copies_but_not_duplicates_confined_to_one_side() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let a = write(left.path(), "a.txt", b"copy");
        let b = write(right.path(), "renamed.bin", b"copy");
        write(left.path(), "local_a", b"local");
        write(left.path(), "local_b", b"local");
        let result = compare(
            left.path(),
            right.path(),
            ComparisonMode::Content,
            |_, _| {},
        )
        .unwrap();
        let matched: Vec<_> = result
            .rows
            .iter()
            .filter(|r| r.status == Status::Identical)
            .collect();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].left.as_ref(), Some(&a.canonicalize().unwrap()));
        assert_eq!(matched[0].right.as_ref(), Some(&b.canonicalize().unwrap()));
        assert_eq!(
            result
                .rows
                .iter()
                .filter(|r| r.status == Status::LeftOnly)
                .count(),
            2
        );
    }

    #[test]
    fn same_roots_and_hard_links_are_reported_as_one_physical_file() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let a = write(left.path(), "a", b"same");
        fs::hard_link(&a, right.path().join("b")).unwrap();
        for mode in [ComparisonMode::RelativePath, ComparisonMode::Content] {
            let same = compare(left.path(), left.path(), mode, |_, _| {}).unwrap();
            assert_eq!(same.rows.len(), 1);
            assert_eq!(same.rows[0].status, Status::SameFile);
        }
        let links = compare(
            left.path(),
            right.path(),
            ComparisonMode::Content,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(links.rows.len(), 1);
        assert_eq!(links.rows[0].status, Status::SameFile);
    }

    #[test]
    fn reference_file_finds_only_external_copies_and_reference_folder_is_supported() {
        let root = tempfile::tempdir().unwrap();
        let a = write(root.path(), "reference/a", b"song");
        let b = write(root.path(), "copies/renamed", b"song");
        fs::hard_link(&a, root.path().join("alias")).unwrap();
        write(root.path(), "other", b"nope");
        for reference in [&a, &root.path().join("reference")] {
            let result = find_reference(reference, root.path(), |_, _| {}).unwrap();
            assert_eq!(result.rows.len(), 1);
            assert_eq!(result.rows[0].status, Status::Identical);
            assert_eq!(
                result.rows[0].left.as_ref(),
                Some(&a.canonicalize().unwrap())
            );
            assert_eq!(
                result.rows[0].right.as_ref(),
                Some(&b.canonicalize().unwrap())
            );
        }
    }

    #[test]
    fn removed_file_is_error_instead_of_a_content_difference() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        write(left.path(), "a", b"same");
        let b = write(right.path(), "a", b"same");
        let result = compare(
            left.path(),
            right.path(),
            ComparisonMode::RelativePath,
            |done, _| {
                if done == 0 {
                    fs::remove_file(&b).unwrap();
                }
            },
        )
        .unwrap();
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].status, Status::Error);
        assert_eq!(result.skipped.len(), 1);
    }

    #[test]
    fn invalid_roots_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        assert!(compare(dir.path(), &missing, ComparisonMode::Content, |_, _| {}).is_err());
        assert!(find_reference(&missing, dir.path(), |_, _| {}).is_err());
    }

    #[test]
    fn reference_folder_never_finds_its_own_members_or_their_hard_links() {
        let root = tempfile::tempdir().unwrap();
        let a = write(root.path(), "reference/a", b"same");
        write(root.path(), "reference/b", b"same");
        fs::hard_link(&a, root.path().join("alias")).unwrap();
        let result =
            find_reference(&root.path().join("reference"), root.path(), |_, _| {}).unwrap();
        assert!(
            !result.rows.iter().any(|r| r.status == Status::Identical),
            "reference members are not external copies"
        );
    }

    #[test]
    fn relative_comparison_rechecks_earlier_rows_before_returning() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let a = write(left.path(), "a", b"same");
        write(right.path(), "a", b"same");
        let result = compare(
            left.path(),
            right.path(),
            ComparisonMode::RelativePath,
            |done, _| {
                if done == 1 {
                    fs::remove_file(&a).unwrap();
                }
            },
        )
        .unwrap();
        assert_eq!(result.rows[0].status, Status::Error);
        assert_eq!(result.skipped.len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn content_comparison_does_not_claim_absence_when_other_side_is_unreadable() {
        use std::os::windows::fs::OpenOptionsExt;
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let a = write(left.path(), "a", b"same");
        write(right.path(), "b", b"same");
        let _lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&a)
            .unwrap();
        let result = compare(
            left.path(),
            right.path(),
            ComparisonMode::Content,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(result.rows.len(), 2);
        assert!(result.rows.iter().all(|r| r.status == Status::Error));
        assert!(!result.skipped.is_empty());
    }
}
