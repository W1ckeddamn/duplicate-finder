use crate::engine::ScanResult;
use crate::job::{ScanContext, Stage};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "mp4"
                    | "mkv"
                    | "mov"
                    | "avi"
                    | "webm"
                    | "m4v"
                    | "wmv"
                    | "mpeg"
                    | "mpg"
                    | "ts"
                    | "mts"
                    | "m2ts"
                    | "3gp"
            )
        })
}

fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
}

struct Tools {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
}

impl Tools {
    fn find(ctx: &ScanContext<'_>) -> Result<Self, String> {
        let app_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let path = std::env::var_os("PATH").unwrap_or_default();
        let suffix = std::env::consts::EXE_SUFFIX;
        for dir in app_dir.into_iter().chain(std::env::split_paths(&path)) {
            ctx.check()?;
            if !dir.is_absolute() {
                continue;
            }
            let tools = Self {
                ffmpeg: dir.join(format!("ffmpeg{suffix}")),
                ffprobe: dir.join(format!("ffprobe{suffix}")),
            };
            let mut available = true;
            for program in [&tools.ffmpeg, &tools.ffprobe] {
                ctx.check()?;
                if !program.is_file() {
                    available = false;
                    break;
                }
                let version = crate::process::run(
                    command(program).arg("-version"),
                    ctx,
                    ctx.options.timeout.min(Duration::from_secs(5)),
                );
                ctx.check()?;
                if !version.is_ok_and(|output| output.status.success()) {
                    available = false;
                    break;
                }
            }
            if available {
                return Ok(tools);
            }
        }
        Err("Для поиска похожих видео положите ffmpeg и ffprobe рядом с приложением или в одну папку из PATH.".into())
    }
}

fn checked(output: Result<Output, String>) -> Result<Vec<u8>, String> {
    let output = output?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .chars()
            .take(400)
            .collect())
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Sample {
    duration: f64,
    pixels: Vec<u8>,
}

fn sample(path: &Path, tools: &Tools, ctx: &ScanContext<'_>) -> Result<Sample, String> {
    let record = crate::exact::snapshot(path).map_err(|e| e.to_string())?;
    if let Some(bytes) = ctx.cached(&record, "video-colors-5", 1)
        && let Ok(sample) = serde_json::from_slice::<Sample>(&bytes)
        && sample.duration.is_finite()
        && sample.duration > 0.0
        && sample.pixels.len() == 3840
    {
        return Ok(sample);
    }
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    ctx.check()?;
    let duration = checked(crate::process::run(
        command(&tools.ffprobe)
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-show_entries",
                "format=duration",
                "-of",
                "default=nw=1:nk=1",
                "-i",
            ])
            .arg(&path),
        ctx,
        ctx.options.timeout,
    ))?;
    let duration = String::from_utf8_lossy(&duration)
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or("Не удалось определить длительность")?;
    let mut pixels = Vec::new();
    for position in [0.1, 0.3, 0.5, 0.7, 0.9] {
        ctx.check()?;
        let frame = checked(crate::process::run(
            command(&tools.ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-nostdin",
                    "-protocol_whitelist",
                    "file",
                    "-ss",
                    &format!("{:.6}", duration * position),
                    "-i",
                ])
                .arg(&path)
                .args([
                    "-map",
                    "0:V:0",
                    "-vf",
                    "scale=16:16:flags=area",
                    "-frames:v",
                    "1",
                    "-pix_fmt",
                    "rgb24",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ]),
            ctx,
            ctx.options.timeout,
        ))?;
        if frame.len() != 16 * 16 * 3 {
            return Err("Не удалось получить кадр".into());
        }
        pixels.extend(frame);
    }
    let sample = Sample { duration, pixels };
    record.validate().map_err(|e| e.to_string())?;
    if let Ok(bytes) = serde_json::to_vec(&sample) {
        ctx.store(&record, "video-colors-5", 1, &bytes);
    }
    Ok(sample)
}

fn similar(a: &Sample, b: &Sample, tolerance: u32) -> bool {
    let duration_difference = (a.duration - b.duration).abs();
    if duration_difference > (a.duration.max(b.duration) * 0.05).max(0.25) {
        return false;
    }
    let difference: u32 = a
        .pixels
        .iter()
        .zip(&b.pixels)
        .map(|(a, b)| u32::from(a.abs_diff(*b)))
        .sum();
    difference * 100 <= tolerance * 255 * a.pixels.len() as u32
}

pub fn scan_controlled(
    root: &Path,
    tolerance: u32,
    ctx: &ScanContext<'_>,
) -> Result<ScanResult, String> {
    let (paths, mut skipped) = crate::job::inventory(root, is_video, ctx)?;
    if paths.is_empty() {
        return Ok(ScanResult {
            groups: Vec::new(),
            scanned: 0,
            skipped,
            ..Default::default()
        });
    }
    ctx.report(Stage::Decoding, 0, paths.len())?;
    let tools = Tools::find(ctx)?;
    let mut entries = Vec::new();
    ctx.check()?;
    for (index, path) in paths.iter().enumerate() {
        ctx.check()?;
        match sample(path, &tools, ctx) {
            Ok(sample) => entries.push((path, sample)),
            Err(error) => skipped.push(format!("{}: {error}", path.display())),
        }
        ctx.report(Stage::Decoding, index + 1, paths.len())?;
    }
    ctx.report(Stage::Comparing, 0, entries.len())?;
    let mut assigned = vec![false; entries.len()];
    let mut groups: Vec<Vec<PathBuf>> = Vec::new();
    for (index, (path, sample)) in entries.iter().enumerate() {
        ctx.report(Stage::Comparing, index, entries.len())?;
        if assigned[index] {
            continue;
        }
        let mut group = vec![(*path).clone()];
        for (other, (candidate, comparison)) in entries.iter().enumerate().skip(index + 1) {
            ctx.check()?;
            if !assigned[other] && similar(sample, comparison, tolerance) {
                assigned[other] = true;
                group.push((*candidate).clone());
            }
        }
        if group.len() > 1 {
            groups.push(group);
        }
    }
    ctx.report(Stage::Comparing, entries.len(), entries.len())?;
    Ok(ScanResult {
        groups,
        scanned: entries.len(),
        skipped,
        ..Default::default()
    })
}
