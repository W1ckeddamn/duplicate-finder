use image::DynamicImage;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use walkdir::WalkDir;

pub struct ImageEntry {
    pub path: PathBuf,
    pub hash: u64,
}

pub struct ScanResult {
    pub groups: Vec<Vec<PathBuf>>,
    pub scanned: usize,
    pub skipped: Vec<String>,
}

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "bmp" | "gif" | "tiff" | "webp"
            )
        })
}

/// Reads the first frame, as Pillow's Image.open(...).convert('L') did.
pub fn dhash(path: &Path) -> Result<u64, String> {
    let image = image::ImageReader::open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?
        .with_guessed_format()
        .map_err(|error| format!("{}: {error}", path.display()))?
        .decode()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let width = image.width() as usize;
    let height = image.height() as usize;
    if width == 0 || height == 0 {
        return Err(format!("{}: empty image", path.display()));
    }
    let gray = pillow_gray(&image);
    let small = resize_gray(&gray, width, height, 9, 8);
    let mut hash = 0_u64;
    for row in 0..8 {
        for col in 0..8 {
            if small[row * 9 + col] > small[row * 9 + col + 1] {
                hash |= 1_u64 << (row * 8 + col);
            }
        }
    }
    Ok(hash)
}

pub fn hash_image(path: &Path) -> Result<u64, String> {
    dhash(path)
}

fn pillow_gray(image: &DynamicImage) -> Vec<u8> {
    match image {
        DynamicImage::ImageLuma8(gray) => gray.as_raw().clone(),
        DynamicImage::ImageLumaA8(gray) => gray.pixels().map(|pixel| pixel[0]).collect(),
        // Pillow's I;16 -> L conversion saturates rather than normalizing.
        DynamicImage::ImageLuma16(gray) => {
            gray.pixels().map(|pixel| pixel[0].min(255) as u8).collect()
        }
        _ => image
            .to_rgb8()
            .pixels()
            .map(|pixel| {
                ((u32::from(pixel[0]) * 19_595
                    + u32::from(pixel[1]) * 38_470
                    + u32::from(pixel[2]) * 7_471
                    + 32_768)
                    >> 16) as u8
            })
            .collect(),
    }
}

fn lanczos(value: f64) -> f64 {
    if value == 0.0 {
        return 1.0;
    }
    if !(-3.0..3.0).contains(&value) {
        return 0.0;
    }
    let angle = value * std::f64::consts::PI;
    (angle.sin() / angle) * ((angle / 3.0).sin() / (angle / 3.0))
}

fn coefficients(input: usize, output: usize) -> Vec<(usize, Vec<i64>)> {
    let scale = input as f64 / output as f64;
    let filter_scale = scale.max(1.0);
    let support = 3.0 * filter_scale;
    (0..output)
        .map(|position| {
            let center = (position as f64 + 0.5) * scale;
            let start = ((center - support + 0.5) as isize).max(0) as usize;
            let end = ((center + support + 0.5) as usize).min(input);
            let weights: Vec<f64> = (start..end)
                .map(|sample| lanczos((sample as f64 - center + 0.5) / filter_scale))
                .collect();
            let sum: f64 = weights.iter().sum();
            let fixed = weights
                .into_iter()
                .map(|weight| {
                    let normalized = if sum == 0.0 { weight } else { weight / sum };
                    (normalized * ((1_u64 << 22) as f64)).round() as i64
                })
                .collect();
            (start, fixed)
        })
        .collect()
}

/// Pillow quantizes the horizontal pass to 8 bits before the vertical pass.
/// Keeping that rounding is important: generic floating-point Lanczos changes hash bits.
fn resize_gray(
    input: &[u8],
    width: usize,
    height: usize,
    out_width: usize,
    out_height: usize,
) -> Vec<u8> {
    let horizontal = if width == out_width {
        input.to_vec()
    } else {
        let weights = coefficients(width, out_width);
        let mut result = vec![0_u8; out_width * height];
        for row in 0..height {
            for (col, (start, coefficients)) in weights.iter().enumerate() {
                let sum =
                    coefficients
                        .iter()
                        .enumerate()
                        .fold(1_i64 << 21, |sum, (index, weight)| {
                            sum + i64::from(input[row * width + start + index]) * weight
                        });
                result[row * out_width + col] = (sum >> 22).clamp(0, 255) as u8;
            }
        }
        result
    };
    if height == out_height {
        return horizontal;
    }
    let weights = coefficients(height, out_height);
    let mut result = vec![0_u8; out_width * out_height];
    for (row, (start, coefficients)) in weights.iter().enumerate() {
        for col in 0..out_width {
            let sum = coefficients
                .iter()
                .enumerate()
                .fold(1_i64 << 21, |sum, (index, weight)| {
                    sum + i64::from(horizontal[(start + index) * out_width + col]) * weight
                });
            result[row * out_width + col] = (sum >> 22).clamp(0, 255) as u8;
        }
    }
    result
}

/// Faithful legacy grouping: exact hash buckets first, then greedy pairs.
/// It deliberately does not merge connected components or remove overlapping groups.
pub fn group_entries(entries: &[ImageEntry], threshold: u32) -> Vec<Vec<PathBuf>> {
    let mut lookup: HashMap<u64, usize> = HashMap::new();
    let mut buckets: Vec<(u64, Vec<PathBuf>)> = Vec::new();
    for entry in entries {
        if let Some(&index) = lookup.get(&entry.hash) {
            buckets[index].1.push(entry.path.clone());
        } else {
            lookup.insert(entry.hash, buckets.len());
            buckets.push((entry.hash, vec![entry.path.clone()]));
        }
    }
    let mut groups: Vec<Vec<PathBuf>> = buckets
        .iter()
        .filter(|(_, files)| files.len() > 1)
        .map(|(_, files)| files.clone())
        .collect();
    if threshold == 0 {
        return groups;
    }
    let mut seen = vec![false; buckets.len()];
    for index in 0..buckets.len() {
        if seen[index] {
            continue;
        }
        for other in index + 1..buckets.len() {
            if !seen[other] && (buckets[index].0 ^ buckets[other].0).count_ones() <= threshold {
                let mut group = buckets[index].1.clone();
                group.extend(buckets[other].1.iter().cloned());
                groups.push(group);
                seen[other] = true;
            }
        }
        seen[index] = true;
    }
    groups
}

pub fn scan(
    root: &Path,
    threshold: u32,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<ScanResult, String> {
    let (paths, mut skipped) = media_paths(root, is_image)?;
    let total = paths.len();
    progress(0, total);
    let completed = AtomicUsize::new(0);
    let results: Vec<Result<ImageEntry, String>> = paths
        .par_iter()
        .map(|path| {
            let result = dhash(path).map(|hash| ImageEntry {
                path: path.clone(),
                hash,
            });
            let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
            progress(done, total);
            result
        })
        .collect();
    let mut entries = Vec::with_capacity(results.len());
    for result in results {
        match result {
            Ok(entry) => entries.push(entry),
            Err(error) => skipped.push(error),
        }
    }
    Ok(ScanResult {
        groups: group_entries(&entries, threshold),
        scanned: entries.len(),
        skipped,
    })
}

pub fn media_paths(
    root: &Path,
    include: fn(&Path) -> bool,
) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    if !root.is_dir() {
        return Err(format!("Folder does not exist: {}", root.display()));
    }
    let mut skipped = Vec::new();
    let mut paths = Vec::new();
    for entry in WalkDir::new(root).follow_links(false) {
        match entry {
            Ok(entry) if entry.file_type().is_file() && include(entry.path()) => {
                paths.push(entry.into_path())
            }
            Ok(_) => {}
            Err(error) => skipped.push(error.to_string()),
        }
    }
    paths.sort();
    Ok((paths, skipped))
}

pub fn scan_exact(
    root: &Path,
    include: fn(&Path) -> bool,
    progress: impl Fn(usize, usize),
) -> Result<ScanResult, String> {
    let (paths, mut skipped) = media_paths(root, include)?;
    let mut buckets: HashMap<blake3::Hash, Vec<usize>> = HashMap::new();
    let mut groups: Vec<Vec<PathBuf>> = Vec::new();
    let mut scanned = 0;
    progress(0, paths.len());
    for (index, path) in paths.iter().enumerate() {
        let result = (|| -> std::io::Result<()> {
            let mut hasher = blake3::Hasher::new();
            hasher.update_reader(std::fs::File::open(path)?)?;
            let candidates = buckets.entry(hasher.finalize()).or_default();
            for &candidate in candidates.iter() {
                if same_bytes(path, &groups[candidate][0])? {
                    groups[candidate].push(path.clone());
                    return Ok(());
                }
            }
            candidates.push(groups.len());
            groups.push(vec![path.clone()]);
            Ok(())
        })();
        match result {
            Ok(()) => scanned += 1,
            Err(error) => skipped.push(format!("{}: {error}", path.display())),
        }
        progress(index + 1, paths.len());
    }
    groups.retain(|group| group.len() > 1);
    Ok(ScanResult {
        groups,
        scanned,
        skipped,
    })
}

fn same_bytes(first: &Path, second: &Path) -> std::io::Result<bool> {
    use std::io::{BufRead, BufReader};
    let mut first = BufReader::new(std::fs::File::open(first)?);
    let mut second = BufReader::new(std::fs::File::open(second)?);
    loop {
        let left = first.fill_buf()?;
        let right = second.fill_buf()?;
        let count = left.len().min(right.len());
        if count == 0 {
            return Ok(left.is_empty() && right.is_empty());
        }
        if left[..count] != right[..count] {
            return Ok(false);
        }
        first.consume(count);
        second.consume(count);
    }
}

pub fn load_existing_groups(root: &Path) -> Result<Vec<Vec<PathBuf>>, String> {
    let entries = std::fs::read_dir(root).map_err(|error| error.to_string())?;
    let mut folders = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
            && entry
                .file_name()
                .to_string_lossy()
                .starts_with("duplicates_group_")
        {
            folders.push(entry.path());
        }
    }
    folders.sort();
    let mut groups = Vec::new();
    for folder in folders {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&folder).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            if entry
                .file_type()
                .map_err(|error| error.to_string())?
                .is_file()
                && is_image(&entry.path())
            {
                files.push(entry.path());
            }
        }
        files.sort();
        if !files.is_empty() {
            groups.push(files);
        }
    }
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(hashes: &[u64]) -> Vec<ImageEntry> {
        hashes
            .iter()
            .enumerate()
            .map(|(index, &hash)| ImageEntry {
                path: PathBuf::from(format!("{index}.png")),
                hash,
            })
            .collect()
    }

    #[test]
    fn exact_groups_precede_similar_groups() {
        let items = entries(&[0, 0, 1, 3]);
        assert_eq!(
            group_entries(&items, 1),
            vec![
                vec![PathBuf::from("0.png"), PathBuf::from("1.png")],
                vec![
                    PathBuf::from("0.png"),
                    PathBuf::from("1.png"),
                    PathBuf::from("2.png")
                ]
            ]
        );
    }

    #[test]
    fn greedy_groups_do_not_merge_transitive_similarity() {
        let items = entries(&[0, 1, 3]);
        assert_eq!(
            group_entries(&items, 1),
            vec![vec![PathBuf::from("0.png"), PathBuf::from("1.png")]]
        );
        assert!(group_entries(&items, 0).is_empty());
    }

    #[test]
    fn one_anchor_can_appear_in_multiple_pairs() {
        let items = entries(&[0, 1, 2]);
        assert_eq!(group_entries(&items, 1).len(), 2);
    }

    #[test]
    fn invalid_folder_is_an_error() {
        assert!(scan(Path::new("this-folder-does-not-exist-test"), 5, |_, _| {}).is_err());
    }

    #[test]
    fn scan_recurses_and_reports_unreadable_images() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let nested = temp.path().join("nested");
        std::fs::create_dir(&nested)?;
        let image = image::GrayImage::from_pixel(12, 12, image::Luma([80]));
        image.save(temp.path().join("a.png"))?;
        image.save(nested.join("b.PNG"))?;
        std::fs::write(temp.path().join("broken.jpg"), "not an image")?;
        std::fs::write(temp.path().join("ignore.txt"), "not an image")?;
        let result = scan(temp.path(), 0, |_, _| {})?;
        assert_eq!(result.scanned, 2);
        assert_eq!(result.groups.len(), 1);
        assert_eq!(result.groups[0].len(), 2);
        assert_eq!(result.skipped.len(), 1);
        assert!(result.skipped[0].contains("broken.jpg"));
        Ok(())
    }

    #[test]
    fn existing_groups_are_loaded_without_modifying_files() -> Result<(), Box<dyn std::error::Error>>
    {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("duplicates_group_1");
        std::fs::create_dir(&folder)?;
        let image = folder.join("a.PNG");
        std::fs::write(&image, "content is not decoded by group listing")?;
        std::fs::write(folder.join("notes.txt"), "keep")?;
        assert_eq!(
            load_existing_groups(temp.path())?,
            vec![vec![image.clone()]]
        );
        assert_eq!(
            std::fs::read_to_string(image)?,
            "content is not decoded by group listing"
        );
        assert_eq!(std::fs::read_to_string(folder.join("notes.txt"))?, "keep");
        Ok(())
    }

    #[test]
    fn hashes_match_pillow_recordings() -> Result<(), Box<dyn std::error::Error>> {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let cases = std::fs::read_to_string(fixture_root.join("hashes.tsv"))?;
        let mut count = 0;
        for line in cases.lines() {
            let Some((name, expected)) = line.split_once('\t') else {
                continue;
            };
            assert_eq!(
                dhash(&fixture_root.join(name))?,
                u64::from_str_radix(expected, 16)?,
                "{name}"
            );
            count += 1;
        }
        assert!(count >= 20);
        Ok(())
    }

    #[test]
    fn grouping_matches_original_recordings() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/grouping.json");
        let cases: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(fixture)?)?;
        let cases = cases.as_array().ok_or("Expected case array")?;
        for (index, case) in cases.iter().enumerate() {
            let mut entries = Vec::new();
            for entry in case["entries"].as_array().ok_or("Expected entries")? {
                entries.push(ImageEntry {
                    path: PathBuf::from(entry["path"].as_str().ok_or("Expected path")?),
                    hash: u64::from_str_radix(entry["hash"].as_str().ok_or("Expected hash")?, 2)?,
                });
            }
            let threshold = case["threshold"].as_u64().ok_or("Expected threshold")? as u32;
            let actual = group_entries(&entries, threshold);
            assert_eq!(
                serde_json::to_value(actual)?,
                case["groups"],
                "case {index}"
            );
        }
        assert_eq!(cases.len(), 100);
        Ok(())
    }
}
