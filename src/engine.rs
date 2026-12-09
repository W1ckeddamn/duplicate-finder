use crate::job::ScanContext;
use crate::job::{CancellableReader, Stage};
use image::DynamicImage;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct ImageEntry {
    pub path: PathBuf,
    pub hash: u64,
}

#[derive(Default)]
pub struct ScanResult {
    pub groups: Vec<Vec<PathBuf>>,
    pub scanned: usize,
    pub skipped: Vec<String>,
    pub hard_links: Vec<Vec<PathBuf>>,
    pub hashed: usize,
    pub failed_paths: Vec<PathBuf>,
    pub cache_hits: usize,
}

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "bmp" | "gif" | "tif" | "tiff" | "webp"
            )
        })
}

/// Reads the first frame, as Pillow's Image.open(...).convert('L') did.
pub fn dhash(path: &Path) -> Result<u64, String> {
    dhash_controlled(path, &ScanContext::default())
}

pub fn dhash_controlled(path: &Path, ctx: &ScanContext<'_>) -> Result<u64, String> {
    ctx.check()?;
    let record = crate::exact::snapshot(path).map_err(|e| e.to_string())?;
    if let Some(bytes) = ctx.cached(&record, "pillow-dhash", 1)
        && let Ok(bytes) = <[u8; 8]>::try_from(bytes)
    {
        return Ok(u64::from_le_bytes(bytes));
    }
    let file = std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let reader = CancellableReader {
        inner: file,
        context: ctx,
    };
    let image = image::ImageReader::new(std::io::BufReader::new(reader))
        .with_guessed_format()
        .map_err(|error| format!("{}: {error}", path.display()))?
        .decode()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    ctx.check()?;
    let width = image.width() as usize;
    let height = image.height() as usize;
    if width == 0 || height == 0 {
        return Err(format!("{}: empty image", path.display()));
    }
    let gray = pillow_gray(&image);
    ctx.check()?;
    let small = resize_gray(&gray, width, height, 9, 8, ctx)?;
    let mut hash = 0_u64;
    for row in 0..8 {
        for col in 0..8 {
            if small[row * 9 + col] > small[row * 9 + col + 1] {
                hash |= 1_u64 << (row * 8 + col);
            }
        }
    }
    record.validate().map_err(|e| e.to_string())?;
    ctx.store(&record, "pillow-dhash", 1, &hash.to_le_bytes());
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
    ctx: &ScanContext<'_>,
) -> Result<Vec<u8>, String> {
    let horizontal = if width == out_width {
        input.to_vec()
    } else {
        let weights = coefficients(width, out_width);
        let mut result = vec![0_u8; out_width * height];
        for row in 0..height {
            ctx.check()?;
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
        return Ok(horizontal);
    }
    let weights = coefficients(height, out_height);
    let mut result = vec![0_u8; out_width * out_height];
    for (row, (start, coefficients)) in weights.iter().enumerate() {
        ctx.check()?;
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
    ctx.check()?;
    Ok(result)
}

/// Faithful legacy grouping: exact hash buckets first, then greedy pairs.
/// It deliberately does not merge connected components or remove overlapping groups.
pub fn group_entries(entries: &[ImageEntry], threshold: u32) -> Vec<Vec<PathBuf>> {
    group_entries_controlled(entries, threshold, &ScanContext::default())
        .expect("uncancelled grouping")
}

pub fn group_entries_controlled(
    entries: &[ImageEntry],
    threshold: u32,
    ctx: &ScanContext<'_>,
) -> Result<Vec<Vec<PathBuf>>, String> {
    ctx.report(Stage::Comparing, 0, entries.len())?;
    let mut lookup: HashMap<u64, usize> = HashMap::new();
    let mut buckets: Vec<(u64, Vec<PathBuf>)> = Vec::new();
    for entry in entries {
        ctx.check()?;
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
        ctx.report(Stage::Comparing, entries.len(), entries.len())?;
        return Ok(groups);
    }
    let mut seen = vec![false; buckets.len()];
    let index_tree = crate::hamming::Index::new(buckets.iter().map(|bucket| bucket.0), ctx)?;
    for index in 0..buckets.len() {
        ctx.report(Stage::Comparing, index, buckets.len())?;
        if seen[index] {
            continue;
        }
        for other in index_tree
            .within(buckets[index].0, threshold, ctx)?
            .into_iter()
            .filter(|&other| other > index)
        {
            ctx.check()?;
            if !seen[other] && (buckets[index].0 ^ buckets[other].0).count_ones() <= threshold {
                let mut group = buckets[index].1.clone();
                group.extend(buckets[other].1.iter().cloned());
                groups.push(group);
                seen[other] = true;
            }
        }
        seen[index] = true;
    }
    ctx.report(Stage::Comparing, buckets.len(), buckets.len())?;
    Ok(groups)
}

#[cfg(test)]
pub fn scan(
    root: &Path,
    threshold: u32,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<ScanResult, String> {
    let notify = |p: crate::job::Progress| {
        if p.stage == Stage::Decoding {
            progress(p.done, p.total);
        }
    };
    scan_controlled(
        root,
        threshold,
        &ScanContext::new(Default::default(), Default::default(), &notify),
    )
}

pub fn scan_controlled(
    root: &Path,
    threshold: u32,
    ctx: &ScanContext<'_>,
) -> Result<ScanResult, String> {
    let (paths, mut skipped) = crate::job::inventory(root, is_image, ctx)?;
    let total = paths.len();
    ctx.report(Stage::Decoding, 0, total)?;
    let completed = AtomicUsize::new(0);
    let results: Vec<Result<ImageEntry, String>> = paths
        .par_iter()
        .map(|path| {
            ctx.check()?;
            let result = dhash_controlled(path, ctx).map(|hash| ImageEntry {
                path: path.clone(),
                hash,
            });
            let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
            ctx.report(Stage::Decoding, done, total)?;
            result
        })
        .collect();
    ctx.check()?;
    let mut entries = Vec::with_capacity(results.len());
    for result in results {
        match result {
            Ok(entry) => entries.push(entry),
            Err(error) => skipped.push(error),
        }
    }
    Ok(ScanResult {
        groups: group_entries_controlled(&entries, threshold, ctx)?,
        scanned: entries.len(),
        skipped,
        ..Default::default()
    })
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
    #[test]
    fn controlled_image_scan_applies_exclusions_and_discards_cancelled_decode_results() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir(&cache).unwrap();
        let image = image::GrayImage::from_pixel(12, 12, image::Luma([80]));
        image.save(dir.path().join("a.png")).unwrap();
        image.save(dir.path().join("b.png")).unwrap();
        std::fs::write(cache.join("broken.png"), b"broken").unwrap();
        std::fs::write(dir.path().join("ignored.skip.png"), b"broken").unwrap();
        let mut options = crate::job::ScanOptions {
            excluded_dirs: vec![cache],
            patterns: vec!["*.skip.png".into()],
            ..Default::default()
        };
        options.validate().unwrap();
        let ctx = ScanContext::new(options.clone(), Default::default(), &|_| {});
        let result = scan_controlled(dir.path(), 0, &ctx).unwrap();
        assert_eq!(result.scanned, 2);
        assert_eq!(result.groups.len(), 1);
        assert!(result.skipped.is_empty());
        let cancel = crate::job::CancelToken::default();
        let copy = cancel.clone();
        let notify = |p: crate::job::Progress| {
            if p.stage == Stage::Decoding && p.done > 0 {
                copy.cancel();
            }
        };
        let ctx = ScanContext::new(options, cancel, &notify);
        assert!(scan_controlled(dir.path(), 0, &ctx).is_err());
    }
    #[test]
    fn image_grouping_observes_cancellation() {
        let ctx = ScanContext::default();
        ctx.cancel.cancel();
        assert!(group_entries_controlled(&entries(&[0, 1, 2]), 5, &ctx).is_err());
    }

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
