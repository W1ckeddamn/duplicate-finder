//! Explicit file actions. The caller owns selection and confirmation dialogs.

use crate::protection::ProtectionPolicy;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

fn checked_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut unique = HashSet::new();
    paths
        .iter()
        .map(|path| {
            let metadata = fs::symlink_metadata(path)
                .map_err(|e| format!("Cannot access {}: {e}", path.display()))?;
            // Do not follow links for a destructive operation.
            if !metadata.is_file() {
                return Err(format!("Not a regular file: {}", path.display()));
            }
            let canonical = fs::canonicalize(path)
                .map_err(|e| format!("Cannot resolve {}: {e}", path.display()))?;
            if !unique.insert(canonical.clone()) {
                return Err(format!("File listed more than once: {}", path.display()));
            }
            Ok(canonical)
        })
        .collect()
}

/// Send to the system trash only the explicitly selected regular files.
/// Every path is validated before the first file is removed.
pub fn delete_selected(paths: &[PathBuf], policy: &ProtectionPolicy) -> Result<(), String> {
    if paths.is_empty() {
        return Err("Select at least one image.".into());
    }
    checked_files(paths)?;
    for path in paths {
        policy.ensure_writable(path)?;
    }
    for path in paths {
        policy.ensure_writable(path)?;
        trash::delete(path).map_err(|e| {
            format!(
                "Cannot move {} to the recycle bin: {e}. Earlier selected files may already be in the recycle bin.",
                path.display()
            )
        })?;
    }
    Ok(())
}

/// Send selected members of a displayed group to the trash, refusing to remove
/// every member: at least one file of the group must stay on disk.
pub fn delete_from_group(
    group: &[PathBuf],
    selected: &[PathBuf],
    policy: &ProtectionPolicy,
) -> Result<(), String> {
    if selected.is_empty() {
        return Err("Выберите хотя бы один файл.".into());
    }
    let group_ids = checked_files(group)?;
    let selected_ids = checked_files(selected)?;
    let group_set: HashSet<_> = group_ids.iter().collect();
    if selected_ids.iter().any(|path| !group_set.contains(path)) {
        return Err("Все выбранные файлы должны принадлежать показанной группе.".into());
    }
    let selected_set: HashSet<_> = selected_ids.iter().collect();
    if group_ids.iter().all(|path| selected_set.contains(path)) {
        return Err("Нельзя удалить все файлы группы: хотя бы один должен остаться.".into());
    }
    delete_selected(selected, policy)
}

/// Move without replacing an existing destination, including on Unix.
fn move_new(source: &Path, destination: &Path) -> io::Result<()> {
    // A hard link is a fast, atomic no-clobber operation on the same filesystem.
    if fs::hard_link(source, destination).is_ok() {
        if let Err(error) = fs::remove_file(source) {
            let _ = fs::remove_file(destination);
            return Err(error);
        }
        return Ok(());
    }

    copy_new(source, destination)?;
    if let Err(error) = fs::remove_file(source) {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    Ok(())
}

/// Copy to a new file (never overwriting), preserving the modification time.
/// On failure the partial destination is removed.
fn copy_new(source: &Path, destination: &Path) -> io::Result<()> {
    // Across filesystems, create_new still prevents an accidental overwrite.
    let mut input = File::open(source)?;
    let modified = input.metadata()?.modified()?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let copy_result = (|| {
        io::copy(&mut input, &mut output)?;
        output.set_modified(modified)?;
        output.sync_all()?;
        Ok::<(), io::Error>(())
    })();
    drop(output);
    drop(input);
    if let Err(error) = copy_result {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    Ok(())
}

/// Keep a nonempty subset of a displayed group and delete its other members.
/// When restoring, all selected files are moved before any unselected file is deleted.
/// Directory cleanup is intentionally left to the caller.
pub fn keep_selected(
    group: &[PathBuf],
    selected: &[PathBuf],
    restore_to: Option<&Path>,
    policy: &ProtectionPolicy,
) -> Result<(), String> {
    if selected.is_empty() {
        return Err("Select at least one image to keep.".into());
    }
    let group_ids = checked_files(group)?;
    let selected_ids = checked_files(selected)?;
    let group_set: HashSet<_> = group_ids.iter().collect();
    if selected_ids.iter().any(|path| !group_set.contains(path)) {
        return Err("Every selected image must belong to the displayed group.".into());
    }
    let selected_set: HashSet<_> = selected_ids.iter().collect();
    for (path, identity) in group.iter().zip(&group_ids) {
        if !selected_set.contains(identity) {
            policy.ensure_writable(path)?;
        }
    }

    if let Some(directory) = restore_to {
        let directory = fs::canonicalize(directory)
            .map_err(|e| format!("Cannot access restore folder {}: {e}", directory.display()))?;
        if !directory.is_dir() {
            return Err(format!("Not a directory: {}", directory.display()));
        }
        let mut destinations = HashSet::new();
        let mut moves = Vec::new();
        for (source, source_id) in selected.iter().zip(&selected_ids) {
            let filename = source
                .file_name()
                .ok_or_else(|| format!("Missing filename: {}", source.display()))?;
            let destination = directory.join(filename);
            // Case folding catches two names that Windows considers identical.
            let key = if cfg!(windows) {
                destination.to_string_lossy().to_lowercase()
            } else {
                destination.to_string_lossy().into_owned()
            };
            if !destinations.insert(key) {
                return Err(format!(
                    "Conflicting restore filenames: {}",
                    destination.display()
                ));
            }
            if destination == *source_id {
                continue;
            }
            policy.ensure_writable(source)?;
            policy.ensure_writable(&destination)?;
            if fs::symlink_metadata(&destination).is_ok() {
                return Err(format!("Restore would overwrite {}", destination.display()));
            }
            moves.push((source, destination));
        }
        for (source, destination) in moves {
            policy.ensure_writable(source)?;
            policy.ensure_writable(&destination)?;
            move_new(source, &destination).map_err(|e| {
                format!(
                    "Cannot move {} to {}: {e}. No unselected files were deleted; earlier selected files may already be in the restore folder.",
                    source.display(), destination.display()
                )
            })?;
        }
    }

    for (path, identity) in group.iter().zip(&group_ids) {
        if !selected_set.contains(identity) {
            policy.ensure_writable(path)?;
            trash::delete(path).map_err(|e| {
                format!(
                    "Cannot move {} to the recycle bin: {e}. Kept files are safe; some other group members may already be in the recycle bin.",
                    path.display()
                )
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    fn delete_selected(paths: &[PathBuf]) -> Result<(), String> {
        super::delete_selected(paths, &ProtectionPolicy::default())
    }
    fn keep_selected(
        group: &[PathBuf],
        selected: &[PathBuf],
        restore: Option<&Path>,
    ) -> Result<(), String> {
        super::keep_selected(group, selected, restore, &ProtectionPolicy::default())
    }

    #[test]
    fn protection_preflights_every_deletion_before_removing_any_file() {
        let dir = tempdir().unwrap();
        let protected = dir.path().join("safe");
        fs::create_dir(&protected).unwrap();
        let a = file(dir.path(), "unprotected", b"a");
        let b = file(&protected, "protected", b"b");
        let policy = ProtectionPolicy::new(&[protected]).unwrap();
        assert!(super::delete_selected(&[a.clone(), b.clone()], &policy).is_err());
        assert!(a.exists() && b.exists());
    }

    #[test]
    fn restoring_into_a_protected_destination_is_rejected_before_any_mutation() {
        let dir = tempdir().unwrap();
        let protected = dir.path().join("safe");
        fs::create_dir(&protected).unwrap();
        let a = file(dir.path(), "a", b"a");
        let b = file(dir.path(), "b", b"b");
        let policy = ProtectionPolicy::new(std::slice::from_ref(&protected)).unwrap();
        assert!(
            super::keep_selected(
                &[a.clone(), b.clone()],
                std::slice::from_ref(&a),
                Some(&protected),
                &policy
            )
            .is_err()
        );
        assert!(a.exists() && b.exists());
        assert!(!protected.join("a").exists());
    }

    #[test]
    fn keep_cannot_move_or_delete_protected_files_but_may_keep_them_in_place() {
        let dir = tempdir().unwrap();
        let protected = dir.path().join("safe");
        fs::create_dir(&protected).unwrap();
        let a = file(&protected, "a", b"a");
        let b = file(dir.path(), "b", b"b");
        let policy = ProtectionPolicy::new(&[protected]).unwrap();
        let group = vec![a.clone(), b.clone()];
        assert!(super::keep_selected(&group, std::slice::from_ref(&b), None, &policy).is_err());
        assert!(
            super::keep_selected(&group, std::slice::from_ref(&a), Some(dir.path()), &policy)
                .is_err()
        );
        assert!(a.exists() && b.exists());
        super::keep_selected(&group, std::slice::from_ref(&a), None, &policy).unwrap();
        assert!(a.exists() && !b.exists());
    }

    fn file(root: &Path, name: &str, content: &[u8]) -> PathBuf {
        let path = root.join(name);
        fs::write(&path, content).expect("temporary test file");
        path
    }

    #[test]
    fn deleting_from_a_group_must_leave_at_least_one_member() {
        let dir = tempdir().unwrap();
        let a = file(dir.path(), "a", b"same");
        let b = file(dir.path(), "b", b"same");
        let outsider = file(dir.path(), "c", b"same");
        let group = vec![a.clone(), b.clone()];
        let policy = ProtectionPolicy::default();
        assert!(delete_from_group(&group, &group, &policy).is_err());
        // Selection order does not matter.
        assert!(delete_from_group(&group, &[b.clone(), a.clone()], &policy).is_err());
        assert!(delete_from_group(&group, std::slice::from_ref(&outsider), &policy).is_err());
        assert!(delete_from_group(&group, &[], &policy).is_err());
        assert!(a.exists() && b.exists() && outsider.exists());
        delete_from_group(&group, std::slice::from_ref(&b), &policy).unwrap();
        assert!(a.exists() && !b.exists());
        // A single-member group cannot be emptied either.
        assert!(
            delete_from_group(std::slice::from_ref(&a), std::slice::from_ref(&a), &policy).is_err()
        );
        assert!(a.exists());
    }

    #[test]
    fn cross_volume_copy_preserves_bytes_and_modification_time() {
        let dir = tempdir().unwrap();
        let source = file(dir.path(), "source", b"payload");
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let destination = dir.path().join("destination");
        copy_new(&source, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"payload");
        assert_eq!(fs::metadata(&destination).unwrap().modified().unwrap(), old);
        // Never overwrites, and leaves the existing destination intact.
        fs::write(&source, b"other").unwrap();
        assert!(copy_new(&source, &destination).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"payload");
    }

    #[test]
    fn delete_preflights_every_path() {
        let dir = tempdir().expect("temporary directory");
        let present = file(dir.path(), "present.jpg", b"image");
        assert!(delete_selected(&[present.clone(), dir.path().join("missing.jpg")]).is_err());
        assert!(present.exists());
        assert!(delete_selected(&[]).is_err());
        delete_selected(std::slice::from_ref(&present)).expect("delete selected fixture");
        assert!(!present.exists());
    }

    #[test]
    fn keep_requires_nonempty_subset() {
        let dir = tempdir().expect("temporary directory");
        let member = file(dir.path(), "member.jpg", b"member");
        let outsider = file(dir.path(), "outside.jpg", b"outsider");
        assert!(keep_selected(std::slice::from_ref(&member), &[], None).is_err());
        assert!(keep_selected(std::slice::from_ref(&member), &[outsider], None).is_err());
        assert!(member.exists());
    }

    #[test]
    fn keep_in_place_only_removes_unselected_group_members() {
        let dir = tempdir().expect("temporary directory");
        let kept = file(dir.path(), "keep.jpg", b"keep");
        let removed = file(dir.path(), "remove.jpg", b"remove");
        let unrelated = file(dir.path(), "unrelated.jpg", b"unrelated");
        keep_selected(
            &[kept.clone(), removed.clone()],
            std::slice::from_ref(&kept),
            None,
        )
        .expect("keep selected fixture");
        assert!(kept.exists());
        assert!(!removed.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn restores_selected_and_preserves_bytes() {
        let dir = tempdir().expect("temporary directory");
        let group_dir = dir.path().join("duplicates_group_1");
        fs::create_dir(&group_dir).expect("fixture group");
        let kept = file(&group_dir, "keep.jpg", b"original image bytes");
        let removed = file(&group_dir, "remove.jpg", b"other image");
        keep_selected(
            &[kept.clone(), removed.clone()],
            std::slice::from_ref(&kept),
            Some(dir.path()),
        )
        .expect("restore fixture");
        assert_eq!(
            fs::read(dir.path().join("keep.jpg")).expect("restored file"),
            b"original image bytes"
        );
        assert!(!kept.exists());
        assert!(!removed.exists());
    }

    #[test]
    fn existing_destination_prevents_all_moves_and_deletions() {
        let dir = tempdir().expect("temporary directory");
        let group_dir = dir.path().join("group");
        fs::create_dir(&group_dir).expect("fixture group");
        let first = file(&group_dir, "first.jpg", b"first");
        let conflict = file(&group_dir, "conflict.jpg", b"source");
        let removed = file(&group_dir, "remove.jpg", b"remove");
        let existing = file(dir.path(), "conflict.jpg", b"existing");
        assert!(
            keep_selected(
                &[first.clone(), conflict.clone(), removed.clone()],
                &[first.clone(), conflict.clone()],
                Some(dir.path())
            )
            .is_err()
        );
        assert!(first.exists() && conflict.exists() && removed.exists());
        assert_eq!(fs::read(existing).expect("existing fixture"), b"existing");
        assert!(!dir.path().join("first.jpg").exists());
    }

    #[test]
    fn duplicate_basenames_prevent_all_moves() {
        let dir = tempdir().expect("temporary directory");
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::create_dir(&a).expect("fixture directory");
        fs::create_dir(&b).expect("fixture directory");
        let first = file(&a, "same.jpg", b"first");
        let second = file(&b, "same.jpg", b"second");
        let group = vec![first.clone(), second.clone()];
        assert!(keep_selected(&group, &group, Some(dir.path())).is_err());
        assert!(first.exists() && second.exists());
        assert!(!dir.path().join("same.jpg").exists());
    }

    #[test]
    fn restore_to_current_folder_keeps_selected_in_place() {
        let dir = tempdir().expect("temporary directory");
        let kept = file(dir.path(), "keep.jpg", b"keep");
        let removed = file(dir.path(), "remove.jpg", b"remove");
        keep_selected(
            &[kept.clone(), removed.clone()],
            std::slice::from_ref(&kept),
            Some(dir.path()),
        )
        .expect("keep in existing location");
        assert!(kept.exists());
        assert!(!removed.exists());
    }
}
