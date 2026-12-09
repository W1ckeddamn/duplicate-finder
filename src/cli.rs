use crate::comparison::ComparisonMode;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Images,
    Videos,
    All,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Scan {
        root: PathBuf,
        kind: MediaKind,
        exact: bool,
        threshold: u32,
    },
    Compare {
        left: PathBuf,
        right: PathBuf,
        mode: ComparisonMode,
    },
    Reference {
        reference: PathBuf,
        collection: PathBuf,
    },
    Hash(PathBuf),
    Group {
        input: PathBuf,
        threshold: u32,
    },
    ClearCache,
    Methods,
    Capabilities,
    Analyze {
        root: PathBuf,
        method: String,
        tolerance_bits: u64,
    },
    Help,
}

fn value(args: &[String], index: usize) -> Result<&str, String> {
    args.get(index)
        .filter(|s| !s.is_empty() && !s.starts_with("--"))
        .map(String::as_str)
        .ok_or_else(|| "Missing argument; use --help".to_string())
}

pub fn parse_request(args: &[String]) -> Result<(Command, crate::job::ScanOptions), String> {
    let mut options = crate::job::ScanOptions {
        cache_enabled: true,
        ..Default::default()
    };
    let mut command_args = Vec::new();
    let mut index = 0;
    let mut used = false;
    let mut single = std::collections::HashSet::new();
    while index < args.len() {
        let flag = args[index].as_str();
        if flag == "--no-cache" {
            options.cache_enabled = false;
            index += 1;
            continue;
        }
        if flag == "--refresh" {
            options.force_refresh = true;
            index += 1;
            continue;
        }
        if flag == "--export" {
            options.export_path = Some(value(args, index + 1)?.into());
            used = true;
            index += 2;
            continue;
        }
        if matches!(
            flag,
            "--exclude-dir"
                | "--exclude-pattern"
                | "--exclude-ext"
                | "--min-size"
                | "--protect"
                | "--timeout"
        ) {
            used = true;
            let value = value(args, index + 1)?;
            match flag {
                "--exclude-dir" => options.excluded_dirs.push(value.into()),
                "--exclude-pattern" => options.patterns.push(value.into()),
                "--exclude-ext" => options.extensions.push(value.into()),
                "--protect" => options.protected_dirs.push(value.into()),
                "--min-size" | "--timeout" => {
                    if !single.insert(flag) {
                        return Err(format!("Repeated option: {flag}"));
                    }
                    let number = value.parse::<u64>().map_err(|e| e.to_string())?;
                    if flag == "--min-size" {
                        options.min_size = number;
                    } else {
                        options.timeout = std::time::Duration::from_secs(number);
                    }
                }
                _ => unreachable!(),
            }
            index += 2;
        } else {
            command_args.push(args[index].clone());
            index += 1;
        }
    }
    let command = parse(&command_args)?;
    if used
        && !matches!(
            command,
            Command::Scan { .. }
                | Command::Compare { .. }
                | Command::Reference { .. }
                | Command::Analyze { .. }
        )
    {
        return Err("Scan settings apply only to --scan, --compare and --find".into());
    }
    options.validate()?;
    Ok((command, options))
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    let first = args.first().map(String::as_str).unwrap_or("--help");
    match first {
        "--methods" if args.len() == 1 => Ok(Command::Methods),
        "--capabilities" if args.len() == 1 => Ok(Command::Capabilities),
        "--analyze" => {
            let root = value(args, 1)?.into();
            let mut method = None;
            let mut tolerance = 0.05_f64;
            let mut index = 2;
            let mut flags = std::collections::HashSet::new();
            while index < args.len() {
                if !flags.insert(args[index].as_str()) {
                    return Err("Repeated analysis option".into());
                }
                match args[index].as_str() {
                    "--method" => method = Some(value(args, index + 1)?.to_string()),
                    "--tolerance" => {
                        tolerance = value(args, index + 1)?
                            .parse::<f64>()
                            .map_err(|e| e.to_string())?
                    }
                    _ => {
                        return Err(
                            "Use --analyze FOLDER --method METHOD [--tolerance FRACTION]".into(),
                        );
                    }
                }
                index += 2;
            }
            let method = method.ok_or("Missing --method")?;
            if !tolerance.is_finite()
                || tolerance < 0.0
                || (method != "geo-route" && tolerance > 1.0)
            {
                return Err("Tolerance must be 0..1 (geo-route: metres)".into());
            }
            if !crate::content::methods().iter().any(|m| m.id == method) {
                return Err(format!("Unknown method: {method}"));
            }
            Ok(Command::Analyze {
                root,
                method,
                tolerance_bits: tolerance.to_bits(),
            })
        }
        "--clear-cache" if args.len() == 1 => Ok(Command::ClearCache),
        "--help" if args.len() <= 1 => Ok(Command::Help),
        "--hash" if args.len() == 2 => Ok(Command::Hash(value(args, 1)?.into())),
        "--compare" => {
            let left = value(args, 1)?.into();
            let right = value(args, 2)?.into();
            let mode = if args.len() == 3 {
                ComparisonMode::RelativePath
            } else if args.len() == 5 && args[3] == "--by" {
                match value(args, 4)? {
                    "path" => ComparisonMode::RelativePath,
                    "content" => ComparisonMode::Content,
                    _ => return Err("--by must be path or content".into()),
                }
            } else {
                return Err("Use --compare LEFT RIGHT [--by path|content]".into());
            };
            Ok(Command::Compare { left, right, mode })
        }
        "--find" if args.len() == 4 && args[2] == "--in" => Ok(Command::Reference {
            reference: value(args, 1)?.into(),
            collection: value(args, 3)?.into(),
        }),
        "--scan" | "--group-hashes" => {
            let root = PathBuf::from(value(args, 1)?);
            let mut kind = MediaKind::Images;
            let mut exact = false;
            let mut threshold = None;
            let mut seen = std::collections::HashSet::new();
            let mut index = 2;
            while index < args.len() {
                let option = args[index].as_str();
                if !seen.insert(option) {
                    return Err(format!("Repeated option: {option}"));
                }
                match option {
                    "--all" | "--video" if first == "--scan" => {
                        if kind != MediaKind::Images {
                            return Err("--all and --video conflict".into());
                        }
                        kind = if option == "--all" {
                            MediaKind::All
                        } else {
                            MediaKind::Videos
                        };
                    }
                    "--exact" if first == "--scan" => exact = true,
                    "--threshold" => {
                        index += 1;
                        let number = value(args, index)?
                            .parse::<u32>()
                            .map_err(|e| e.to_string())?;
                        if number > 64 {
                            return Err("Threshold must be between 0 and 64".into());
                        }
                        threshold = Some(number);
                    }
                    _ => return Err(format!("Unknown option: {option}")),
                }
                index += 1;
            }
            if threshold.is_some() && (exact || kind == MediaKind::All) {
                return Err("--threshold cannot be combined with exact comparison".into());
            }
            if first == "--group-hashes" {
                return Ok(Command::Group {
                    input: root,
                    threshold: threshold.unwrap_or(5),
                });
            }
            Ok(Command::Scan {
                root,
                kind,
                exact: exact || kind == MediaKind::All,
                threshold: threshold.unwrap_or(5),
            })
        }
        _ => Err("Unknown or incomplete command; use --help".into()),
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    use crate::{comparison, engine};
    let (command, options) = parse_request(args)?;
    let context = crate::job::ScanContext::new(options, Default::default(), &|_| {});
    let json = match command {
        Command::Analyze {
            root,
            method,
            tolerance_bits,
        } => serde_json::to_value(crate::content::analyze(
            &root,
            &method,
            f64::from_bits(tolerance_bits),
            &context,
        )?)
        .map_err(|e| e.to_string())?,
        Command::Methods => {
            serde_json::to_value(crate::content::methods()).map_err(|e| e.to_string())?
        }
        Command::Capabilities => crate::helper::invoke("capabilities", None, None, &context)?,
        Command::Scan {
            root,
            kind,
            exact,
            threshold,
        } => {
            let result = crate::scan_media(&root, kind, exact, threshold, &context)?;
            serde_json::json!({"groups": result.groups, "scanned": result.scanned, "skipped": result.skipped,
                "hard_links": result.hard_links, "hashed": result.hashed,"cache_hits":result.cache_hits})
        }
        Command::Compare { left, right, mode } => report_json(comparison::compare_controlled(
            &left, &right, mode, &context,
        )?),
        Command::Reference {
            reference,
            collection,
        } => report_json(comparison::find_reference_controlled(
            &reference,
            &collection,
            &context,
        )?),
        Command::Hash(path) => {
            println!("{}", engine::hash_image(&path)?);
            return Ok(());
        }
        Command::Group { input, threshold } => {
            let value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(input).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            let entries = value
                .as_array()
                .ok_or("Expected an array")?
                .iter()
                .map(|item| {
                    let path = item["path"].as_str().ok_or("Missing path")?;
                    let hash = item["hash"].as_str().ok_or("Missing binary hash")?;
                    Ok(engine::ImageEntry {
                        path: path.into(),
                        hash: u64::from_str_radix(hash, 2).map_err(|e| e.to_string())?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            serde_json::json!(engine::group_entries(&entries, threshold))
        }
        Command::ClearCache => {
            crate::cache::clear_default()?;
            serde_json::json!({"cache_cleared":true})
        }
        Command::Help => {
            println!(
                "Duplicate Finder\n  duplicate-finder.exe [folder]\n  --scan FOLDER [--all | --video] [--exact | --threshold 0..64]\n  --compare LEFT RIGHT [--by path|content]\n  --find REFERENCE --in COLLECTION\n  --analyze FOLDER --method METHOD [--tolerance 0..1]\n  --methods | --capabilities | --clear-cache\n  --hash IMAGE\n  --group-hashes JSON [--threshold 0..64]\n  Common options: --no-cache, --refresh, --export REPORT.json|REPORT.csv. Geo tolerance is in metres. Advanced reports are read-only.\n  Scan settings: --exclude-dir FOLDER, --exclude-pattern MASK, --exclude-ext EXT, --min-size BYTES, --protect FOLDER, --timeout SECONDS (1..3600, default 30). Lists may repeat.\n  --all compares exact copies of any file type; --compare and --find are read-only."
            );
            return Ok(());
        }
    };
    if let Some(path) = &context.options.export_path {
        crate::results::export(
            path,
            &json,
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("csv")),
            &crate::protection::ProtectionPolicy::new(&context.options.protected_dirs)?,
        )?;
    }
    println!("{json}");
    Ok(())
}

fn report_json(result: crate::comparison::ComparisonResult) -> serde_json::Value {
    serde_json::json!({"rows": result.rows.iter().map(|row| serde_json::json!({
        "left": row.left, "right": row.right, "status": row.status.code()
    })).collect::<Vec<_>>(), "skipped": result.skipped})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn common_scan_settings_accept_repeatable_lists_and_reject_invalid_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let (command, options) = parse_request(&args(&[
            "--scan",
            path,
            "--all",
            "--exclude-dir",
            path,
            "--exclude-pattern",
            "*.tmp",
            "--exclude-pattern",
            "cache/*",
            "--exclude-ext",
            ".BAK",
            "--min-size",
            "1024",
            "--protect",
            path,
            "--timeout",
            "15",
        ]))
        .unwrap();
        assert!(matches!(
            command,
            Command::Scan {
                kind: MediaKind::All,
                ..
            }
        ));
        assert_eq!(options.min_size, 1024);
        assert_eq!(options.patterns.len(), 2);
        assert_eq!(options.extensions, vec!["bak"]);
        assert_eq!(options.timeout.as_secs(), 15);
        assert_eq!(options.protected_dirs.len(), 1);
        for values in [
            vec!["--scan", path, "--min-size", "-1"],
            vec!["--scan", path, "--timeout", "0"],
            vec!["--scan", path, "--timeout"],
            vec!["--scan", path, "--min-size", "1", "--min-size", "2"],
            vec!["--help", "--exclude-ext", "tmp"],
        ] {
            assert!(
                parse_request(&args(&values)).is_err(),
                "accepted {values:?}"
            );
        }
    }
    #[test]
    fn all_files_scan_is_exact_and_paths_with_spaces_are_preserved() {
        assert_eq!(
            parse(&args(&["--scan", "C:/My Files", "--all"])).unwrap(),
            Command::Scan {
                root: "C:/My Files".into(),
                kind: MediaKind::All,
                exact: true,
                threshold: 5,
            }
        );
        assert_eq!(
            parse(&args(&["--scan", "photos", "--threshold", "0"])).unwrap(),
            Command::Scan {
                root: "photos".into(),
                kind: MediaKind::Images,
                exact: false,
                threshold: 0,
            }
        );
        assert_eq!(
            parse(&args(&["--scan", "videos", "--video", "--exact"])).unwrap(),
            Command::Scan {
                root: "videos".into(),
                kind: MediaKind::Videos,
                exact: true,
                threshold: 5,
            }
        );
    }
    #[test]
    fn comparison_and_reference_commands_require_explicit_roots() {
        assert_eq!(
            parse(&args(&["--compare", "left", "right", "--by", "content"])).unwrap(),
            Command::Compare {
                left: "left".into(),
                right: "right".into(),
                mode: ComparisonMode::Content,
            }
        );
        assert_eq!(
            parse(&args(&["--find", "song.flac", "--in", "music"])).unwrap(),
            Command::Reference {
                reference: "song.flac".into(),
                collection: "music".into(),
            }
        );
    }
    #[test]
    fn rejects_missing_values_unknown_and_conflicting_options() {
        for values in [
            vec!["--scan"],
            vec!["--scan", "--all"],
            vec!["--scan", "x", "--threshold"],
            vec!["--scan", "x", "--all", "--video"],
            vec!["--scan", "x", "--all", "--threshold", "5"],
            vec!["--scan", "x", "--exact", "--threshold", "5"],
            vec!["--scan", "x", "--what"],
            vec!["--scan", "x", "--threshold", "65"],
            vec!["--compare", "x"],
            vec!["--compare", "x", "y", "--by", "bad"],
            vec!["--find", "x"],
        ] {
            assert!(parse(&args(&values)).is_err(), "accepted {values:?}");
        }
    }
}
