use std::path::{Path, PathBuf};
pub fn tool(name: &str) -> Result<PathBuf, String> {
    let app = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    for directory in app.into_iter().chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )) {
        if !directory.is_absolute() {
            continue;
        }
        let path = directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(format!(
        "Не найден {name}. Добавьте инструмент рядом с приложением или в PATH."
    ))
}
pub fn root() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("DUPLICATE_FINDER_HELPERS").map(PathBuf::from) {
        if path.is_dir() {
            return Ok(path);
        }
        return Err("Invalid DUPLICATE_FINDER_HELPERS".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    for ancestor in exe.ancestors().skip(1).take(5) {
        let path = ancestor.join("helpers");
        if path.is_dir() {
            return Ok(path);
        }
    }
    Err("Не найдены дополнительные обработчики (папка helpers)".into())
}
pub fn python() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("DUPLICATE_FINDER_PYTHON").map(PathBuf::from) {
        if path.is_file() {
            return Ok(path);
        }
        return Err("Invalid DUPLICATE_FINDER_PYTHON".into());
    }
    let root = root()?;
    let local = root
        .parent()
        .unwrap_or(&root)
        .join("tools/python/python.exe");
    if local.is_file() {
        return Ok(local);
    }
    tool("python3").or_else(|_| tool("python"))
}

pub fn invoke(
    command: &str,
    method: Option<&str>,
    path: Option<&Path>,
    ctx: &crate::job::ScanContext<'_>,
) -> Result<serde_json::Value, String> {
    invoke_inner(command, method, path, None, ctx)
}

pub fn invoke_batch(
    paths: &[PathBuf],
    method: &str,
    ctx: &crate::job::ScanContext<'_>,
) -> Result<serde_json::Value, String> {
    if paths.is_empty() || paths.len() > 8 {
        return Err("Batch must contain 1..8 paths".into());
    }
    let json = serde_json::to_string(paths).map_err(|e| e.to_string())?;
    if json.encode_utf16().count() > 24000 {
        return Err("Batch paths exceed command-line limit".into());
    }
    invoke_inner("batch", Some(method), None, Some(&json), ctx)
}

fn invoke_inner(
    command: &str,
    method: Option<&str>,
    path: Option<&Path>,
    batch: Option<&str>,
    ctx: &crate::job::ScanContext<'_>,
) -> Result<serde_json::Value, String> {
    let root = root()?;
    let python = python()?;
    let mut process = std::process::Command::new(python);
    process
        .arg(root.join("runner.py"))
        .arg(command)
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONUTF8", "1")
        .env("NoDefaultCurrentDirectoryInExePath", "1")
        .env("OMP_NUM_THREADS", "2")
        .env("OPENBLAS_NUM_THREADS", "2");
    for (name, env) in [
        ("ffmpeg", "DUPLICATE_FINDER_FFMPEG"),
        ("ffprobe", "DUPLICATE_FINDER_FFPROBE"),
    ] {
        if let Ok(tool) = tool(name) {
            process.env(env, tool);
        }
    }
    if let Some(method) = method {
        process.arg("--method").arg(method);
    }
    if let Some(path) = path {
        process.arg("--path").arg(path);
    }
    if let Some(batch) = batch {
        process.arg("--paths-json").arg(batch);
    }
    let output = crate::process::run(&mut process, ctx, ctx.options.timeout)?;
    ctx.check()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .chars()
            .take(1200)
            .collect());
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("Invalid helper output: {e}"))
}

pub fn signature(method: &str) -> Result<String, String> {
    let root = root()?;
    let mut hasher = blake3::Hasher::new();
    for file in [
        "runner.py",
        "representations.py",
        "legacy_office.py",
        "media.py",
        "semantic.py",
        "requirements.lock",
    ] {
        if let Ok(bytes) = std::fs::read(root.join(file)) {
            hasher.update(&bytes);
        }
    }
    if method.starts_with("semantic-") {
        let folder = std::env::var_os("DUPLICATE_FINDER_MODELS")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.parent().unwrap_or(&root).join("models"));
        let model = folder.join(if method == "semantic-image" {
            "image.onnx"
        } else {
            "audio.onnx"
        });
        let mut file =
            std::fs::File::open(model).map_err(|e| format!("Local model unavailable: {e}"))?;
        hasher.update_reader(&mut file).map_err(|e| e.to_string())?;
    }
    Ok(hasher.finalize().to_hex().to_string())
}
