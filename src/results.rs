use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Criterion {
    Resolution,
    Size,
    PreferredFolder,
    Oldest,
    Newest,
}
#[cfg(test)]
pub fn recommend(
    paths: &[PathBuf],
    criterion: Criterion,
    preferred: Option<&Path>,
) -> Option<PathBuf> {
    recommend_controlled(
        paths,
        criterion,
        preferred,
        &crate::job::ScanContext::default(),
    )
    .ok()
    .flatten()
}
pub fn recommend_controlled(
    paths: &[PathBuf],
    criterion: Criterion,
    preferred: Option<&Path>,
    ctx: &crate::job::ScanContext<'_>,
) -> Result<Option<PathBuf>, String> {
    ctx.check()?;
    let preferred = preferred.and_then(|p| p.canonicalize().ok());
    let mut choices: Vec<_> = paths
        .iter()
        .filter_map(|path| {
            if ctx.cancel.is_cancelled() {
                return None;
            }
            let meta = std::fs::metadata(path).ok()?;
            let pixels = image::image_dimensions(path)
                .map(|(w, h)| u64::from(w) * u64::from(h))
                .unwrap_or(0);
            let preferred = preferred
                .as_ref()
                .zip(path.canonicalize().ok())
                .is_some_and(|(p, f)| crate::protection::contains(p, &f));
            let time = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .unwrap_or_default()
                .as_nanos();
            let score = match criterion {
                Criterion::Resolution => (pixels as u128, meta.len() as u128),
                Criterion::Size => (meta.len() as u128, pixels as u128),
                Criterion::PreferredFolder => (u128::from(preferred), pixels as u128),
                Criterion::Oldest => (u128::MAX - time, 0),
                Criterion::Newest => (time, 0),
            };
            Some((score, path.clone()))
        })
        .collect();
    choices.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ctx.check()?;
    Ok(choices.into_iter().next().map(|(_, p)| p))
}
pub fn releasable_bytes(paths: &[PathBuf]) -> u64 {
    let mut ids = std::collections::HashSet::new();
    let mut total = 0_u64;
    for path in paths {
        let Ok(record) = crate::exact::snapshot(path) else {
            continue;
        };
        if !ids.insert(record.identity_key()) {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(path) else {
            continue;
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // MetadataExt does not expose the link count on all stable Rust
            // versions, so query the handle information through Windows.
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
            };
            let Ok(file) = std::fs::File::open(path) else {
                continue;
            };
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
                || info.nNumberOfLinks != 1
            {
                continue;
            }
            let _ = metadata.file_size();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() != 1 {
                continue;
            }
        }
        total = total.saturating_add(metadata.len());
    }
    total
}

/// Write a report under a new name. Never truncate an existing file.
pub fn export(
    path: &Path,
    value: &serde_json::Value,
    csv: bool,
    policy: &crate::protection::ProtectionPolicy,
) -> Result<(), String> {
    use std::io::Write;
    policy.ensure_writable(path)?;
    let bytes = if csv {
        render_csv(value).into_bytes()
    } else {
        serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?
    };
    // Exclusive creation rejects existing files, hard links and dangling symlinks.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                format!(
                    "Файл уже существует: {}. Выберите новое имя отчёта.",
                    path.display()
                )
            } else {
                format!("Не удалось создать отчёт {}: {error}", path.display())
            }
        })?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|error| {
            format!(
                "Не удалось записать отчёт {}: {error}. Новый файл может быть неполным.",
                path.display()
            )
        })
}

fn render_csv(value: &serde_json::Value) -> String {
    fn quote(value: &str) -> String {
        let guarded = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
            format!("'{value}")
        } else {
            value.into()
        };
        format!("\"{}\"", guarded.replace('"', "\"\""))
    }
    let method = quote(value["method"].as_str().unwrap_or_default());
    let mut csv = String::from(
        "group,left,right,status,explanation,difference,left_start,right_start,duration,method\r\n",
    );
    if let Some(groups) = value["groups"]
        .as_array()
        .filter(|_| !value["matches"].is_array())
    {
        for (index, group) in groups.iter().enumerate() {
            if let Some(paths) = group.as_array() {
                for path in paths {
                    csv.push_str(&format!(
                        "{},{},,,,,,,,{}\r\n",
                        index + 1,
                        quote(path.as_str().unwrap_or_default()),
                        method
                    ));
                }
            }
        }
    }
    if let Some(rows) = value["rows"]
        .as_array()
        .or_else(|| value["matches"].as_array())
    {
        for row in rows {
            let number = |key: &str| {
                if row[key].is_number() {
                    row[key].to_string()
                } else {
                    String::new()
                }
            };
            csv.push_str(&format!(
                ",{},{},{},{},{},{},{},{},{}\r\n",
                quote(row["left"].as_str().unwrap_or_default()),
                quote(row["right"].as_str().unwrap_or_default()),
                quote(row["status"].as_str().unwrap_or_default()),
                quote(row["explanation"].as_str().unwrap_or_default()),
                number("difference"),
                number("left_start"),
                number("right_start"),
                number("duration"),
                method
            ));
        }
    }
    if let Some(errors) = value["skipped"].as_array() {
        for error in errors {
            csv.push_str(&format!(
                ",,,error,{},,,,,{}\r\n",
                quote(error.as_str().unwrap_or_default()),
                method
            ));
        }
    }
    csv
}

#[cfg(test)]
mod tests {
    use super::*;
    fn export(path: &Path, value: &serde_json::Value, csv: bool) -> Result<(), String> {
        super::export(path, value, csv, &Default::default())
    }
    #[test]
    fn export_respects_protection_and_creates_new_report() {
        let dir = tempfile::tempdir().unwrap();
        let safe = dir.path().join("safe");
        std::fs::create_dir(&safe).unwrap();
        let policy = crate::protection::ProtectionPolicy::new(std::slice::from_ref(&safe)).unwrap();
        let destination = safe.join("new.json");
        assert!(super::export(&destination, &serde_json::json!({}), false, &policy).is_err());
        assert!(!destination.exists());
        let output = dir.path().join("report.json");
        super::export(&output, &serde_json::json!({"groups":[]}), false, &policy).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(output).unwrap()).unwrap(),
            serde_json::json!({"groups":[]})
        );
    }

    #[test]
    fn csv_preserves_fragment_evidence_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.csv");
        export(&path, &serde_json::json!({"method":"audio-fragment","matches":[{"left":"a.wav","right":"b.wav","status":"similar","difference":0.02,"left_start":1.5,"right_start":20.0,"duration":4.5,"explanation":"test"}],"skipped":["broken.wav: decode failed"]}), true).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("difference,left_start,right_start,duration,method"));
        assert!(text.contains("0.02,1.5,20.0,4.5"));
        assert!(text.contains("broken.wav: decode failed"));
    }

    #[test]
    fn export_never_overwrites_existing_files_or_hard_link_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.json");
        let alias = dir.path().join("alias.csv");
        std::fs::write(&original, b"original bytes").unwrap();
        std::fs::hard_link(&original, &alias).unwrap();
        for (path, csv) in [(&original, false), (&alias, true)] {
            assert!(export(path, &serde_json::json!({"groups":[]}), csv).is_err());
            assert_eq!(std::fs::read(&original).unwrap(), b"original bytes");
        }
    }

    #[test]
    fn recommendation_is_deterministic_and_links_do_not_overstate_space() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::write(&a, b"small").unwrap();
        std::fs::write(&b, b"larger file").unwrap();
        assert_eq!(
            recommend(&[b.clone(), a.clone()], Criterion::Size, None),
            Some(b.clone())
        );
        let alias = dir.path().join("alias");
        std::fs::hard_link(&a, &alias).unwrap();
        assert_eq!(
            releasable_bytes(&[a.clone(), alias]),
            0,
            "conservative for multiply-linked files"
        );
        assert_eq!(releasable_bytes(std::slice::from_ref(&b)), 11);
    }
}
