use crate::engine::{ScanResult, media_paths};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn command(program: &str) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
}

fn checked(output: std::io::Result<Output>) -> Result<Vec<u8>, String> {
    let output = output.map_err(|error| error.to_string())?;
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

struct Sample {
    duration: f64,
    pixels: Vec<u8>,
}

fn sample(path: &Path) -> Result<Sample, String> {
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    let duration = checked(
        command("ffprobe")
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
            .arg(&path)
            .output(),
    )?;
    let duration = String::from_utf8_lossy(&duration)
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or("Не удалось определить длительность")?;
    let mut pixels = Vec::new();
    for position in [0.1, 0.3, 0.5, 0.7, 0.9] {
        let frame = checked(
            command("ffmpeg")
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
                ])
                .output(),
        )?;
        if frame.len() != 16 * 16 * 3 {
            return Err("Не удалось получить кадр".into());
        }
        pixels.extend(frame);
    }
    Ok(Sample { duration, pixels })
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

pub fn scan(
    root: &Path,
    tolerance: u32,
    progress: impl Fn(usize, usize),
) -> Result<ScanResult, String> {
    let (paths, mut skipped) = media_paths(root, is_video)?;
    if !paths.is_empty() {
        for program in ["ffmpeg", "ffprobe"] {
            if !command(program)
                .arg("-version")
                .output()
                .is_ok_and(|output| output.status.success())
            {
                return Err(format!(
                    "Для поиска похожих видео нужен {program} в PATH. Точные копии можно искать без FFmpeg."
                ));
            }
        }
    }
    let mut entries = Vec::new();
    progress(0, paths.len());
    for (index, path) in paths.iter().enumerate() {
        match sample(path) {
            Ok(sample) => entries.push((path, sample)),
            Err(error) => skipped.push(format!("{}: {error}", path.display())),
        }
        progress(index + 1, paths.len());
    }
    let mut assigned = vec![false; entries.len()];
    let mut groups: Vec<Vec<PathBuf>> = Vec::new();
    for (index, (path, sample)) in entries.iter().enumerate() {
        if assigned[index] {
            continue;
        }
        let mut group = vec![(*path).clone()];
        for (other, (candidate, comparison)) in entries.iter().enumerate().skip(index + 1) {
            if !assigned[other] && similar(sample, comparison, tolerance) {
                assigned[other] = true;
                group.push((*candidate).clone());
            }
        }
        if group.len() > 1 {
            groups.push(group);
        }
    }
    Ok(ScanResult {
        groups,
        scanned: entries.len(),
        skipped,
    })
}
