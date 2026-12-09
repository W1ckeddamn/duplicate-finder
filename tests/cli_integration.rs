use std::path::Path;
use std::process::Command;

fn run(home: &Path, args: &[&str]) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_duplicate-finder"))
        .env("DUPLICATE_FINDER_HOME", home)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn exact_cache_warm_refresh_disabled_and_corruption_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let files = dir.path().join("files");
    std::fs::create_dir(&files).unwrap();
    std::fs::write(files.join("a.bin"), b"same").unwrap();
    std::fs::write(files.join("b.bin"), b"same").unwrap();
    let home = dir.path().join("state");
    let path = files.to_str().unwrap();
    let first = run(&home, &["--scan", path, "--all"]);
    assert_eq!(first["hashed"], 2);
    assert_eq!(first["cache_hits"], 0);
    let warm = run(&home, &["--scan", path, "--all"]);
    assert_eq!(warm["hashed"], 0);
    assert_eq!(warm["cache_hits"], 2);
    let refresh = run(&home, &["--scan", path, "--all", "--refresh"]);
    assert_eq!(refresh["hashed"], 2);
    assert_eq!(refresh["cache_hits"], 0);
    let disabled = run(&home, &["--scan", path, "--all", "--no-cache"]);
    assert_eq!(disabled["hashed"], 2);
    assert_eq!(disabled["cache_hits"], 0);
    std::fs::write(home.join("cache.sqlite"), b"not a database").unwrap();
    let fallback = run(&home, &["--scan", path, "--all"]);
    assert_eq!(fallback["groups"].as_array().unwrap().len(), 1);
    assert_eq!(fallback["scanned"], 2);
    assert!(!fallback["skipped"].as_array().unwrap().is_empty());
}

#[test]
fn method_catalog_is_available_without_optional_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let methods = run(dir.path(), &["--methods"]);
    let methods = methods.as_array().unwrap();
    assert!(methods.len() >= 40);
    assert!(
        methods
            .iter()
            .any(|method| method["id"] == "audio-fingerprint")
    );
    assert!(methods.iter().any(|method| method["id"] == "sqlite-data"));
}

#[test]
fn export_rejects_source_overwrite_and_protected_new_destination() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("original.json");
    std::fs::write(&source, b"original content").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_duplicate-finder"))
        .env("DUPLICATE_FINDER_HOME", dir.path().join("state"))
        .args([
            "--scan",
            dir.path().to_str().unwrap(),
            "--all",
            "--no-cache",
            "--export",
            source.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(std::fs::read(&source).unwrap(), b"original content");
    let destination = dir.path().join("new.csv");
    let output = Command::new(env!("CARGO_BIN_EXE_duplicate-finder"))
        .args([
            "--scan",
            dir.path().to_str().unwrap(),
            "--all",
            "--no-cache",
            "--protect",
            dir.path().to_str().unwrap(),
            "--export",
            destination.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!destination.exists());
}
