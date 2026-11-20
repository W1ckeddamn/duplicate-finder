//! Explicit file actions. The caller owns selection and confirmation dialogs.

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
pub fn delete_selected(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("Select at least one image.".into());
    }
    checked_files(paths)?;
    for path in paths {
        trash::delete(path).map_err(|e| {
            format!(
                "Cannot move {} to the recycle bin: {e}. Earlier selected files may already be in the recycle bin.",
                path.display()
            )
        })?;
    }
    Ok(())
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

    // Across filesystems, create_new still prevents an accidental overwrite.
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let copy_result = (|| {
        io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        Ok::<(), io::Error>(())
    })();
    drop(output);
    drop(input);
    if let Err(error) = copy_result {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    if let Err(error) = fs::remove_file(source) {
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
            if fs::symlink_metadata(&destination).is_ok() {
                return Err(format!("Restore would overwrite {}", destination.display()));
            }
            moves.push((source, destination));
        }
        for (source, destination) in moves {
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

    fn file(root: &Path, name: &str, content: &[u8]) -> PathBuf {
        let path = root.join(name);
        fs::write(&path, content).expect("temporary test file");
        path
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
