//! Filesystem mutation policy, shared by UI and actual actions.
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub struct ProtectionPolicy {
    roots: Vec<PathBuf>,
}
impl ProtectionPolicy {
    pub fn new(roots: &[PathBuf]) -> Result<Self, String> {
        let roots = roots
            .iter()
            .map(|root| {
                let root = root
                    .canonicalize()
                    .map_err(|e| format!("{}: {e}", root.display()))?;
                if !root.is_dir() {
                    return Err(format!("Not a folder: {}", root.display()));
                }
                Ok(root)
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self { roots })
    }
    pub fn is_protected(&self, path: &Path) -> Result<bool, String> {
        if self.roots.is_empty() {
            return Ok(false);
        }
        let path =
            resolved_path(path).map_err(|e| format!("Cannot resolve {}: {e}", path.display()))?;
        Ok(self.roots.iter().any(|root| contains(root, &path)))
    }
    pub fn ensure_writable(&self, path: &Path) -> Result<(), String> {
        if self.is_protected(path)? {
            Err(format!("Защищённая папка: {}", path.display()))
        } else {
            Ok(())
        }
    }
}

pub(crate) fn contains(root: &Path, path: &Path) -> bool {
    let normalize = |path: &Path| {
        path.components()
            .map(|part| {
                let text = part.as_os_str().to_string_lossy().into_owned();
                if cfg!(windows) {
                    text.to_lowercase()
                } else {
                    text
                }
            })
            .collect::<Vec<_>>()
    };
    normalize(path).starts_with(&normalize(root))
}

/// Resolve existing ancestors so new destinations cannot bypass protection.
pub(crate) fn resolved_path(path: &Path) -> std::io::Result<PathBuf> {
    let mut current = std::path::absolute(path)?;
    let mut suffix = Vec::new();
    loop {
        match current.canonicalize() {
            Ok(mut resolved) => {
                for part in suffix.iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                suffix.push(current.file_name().ok_or(error)?.to_os_string());
                if !current.pop() {
                    return Err(std::io::Error::other("No existing ancestor"));
                }
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_components_protect_nested_paths_but_not_neighbor_prefixes() {
        let root = tempfile::tempdir().unwrap();
        let protected = root.path().join("protected");
        std::fs::create_dir_all(protected.join("nested")).unwrap();
        let policy = ProtectionPolicy::new(std::slice::from_ref(&protected)).unwrap();
        assert!(
            policy
                .ensure_writable(&protected.join("nested/new.txt"))
                .is_err()
        );
        assert!(
            policy
                .ensure_writable(&root.path().join("protected-other/new.txt"))
                .is_ok()
        );
        assert!(ProtectionPolicy::new(&[root.path().join("missing")]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_protection_cannot_be_bypassed_by_case_or_parent_components() {
        let dir = tempfile::tempdir().unwrap();
        let protected = dir.path().join("Safe");
        std::fs::create_dir_all(protected.join("child")).unwrap();
        let file = protected.join("data");
        std::fs::write(&file, b"data").unwrap();
        let policy = ProtectionPolicy::new(std::slice::from_ref(&protected)).unwrap();
        assert!(
            policy
                .ensure_writable(&PathBuf::from(file.to_string_lossy().to_uppercase()))
                .is_err()
        );
        assert!(
            policy
                .ensure_writable(&protected.join("child/../data"))
                .is_err()
        );
    }
}
