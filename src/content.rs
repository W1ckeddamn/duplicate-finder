//! Read-only representation matching. Byte-exact cleanup is a separate workflow.
use crate::job::{ScanContext, Stage};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Feature {
    pub key: Option<String>,
    pub representation: String,
    pub data: serde_json::Value,
    pub description: String,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Evidence {
    pub difference: f64,
    pub explanation: String,
    pub left_start: Option<f64>,
    pub right_start: Option<f64>,
    pub duration: Option<f64>,
}
#[derive(Clone, Serialize, Debug)]
pub struct Match {
    pub left: PathBuf,
    pub right: PathBuf,
    pub status: String,
    #[serde(flatten)]
    pub evidence: Evidence,
}
#[derive(Default, Serialize)]
pub struct AnalysisResult {
    pub method: String,
    pub groups: Vec<Vec<PathBuf>>,
    pub matches: Vec<Match>,
    pub skipped: Vec<String>,
    pub scanned: usize,
    pub cache_hits: usize,
    pub descriptions: std::collections::BTreeMap<PathBuf, String>,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Method {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

pub fn methods() -> Vec<Method> {
    let mut methods: Vec<Method> =
        serde_json::from_str(include_str!("../helpers/methods.json")).unwrap_or_default();
    methods.sort_by(|a, b| a.label.cmp(&b.label));
    methods
}

fn valid_feature(feature: &Feature, method: &str) -> bool {
    if feature.representation != method
        || feature.description.is_empty()
        || !feature.data.is_object()
    {
        return false;
    }
    if feature
        .key
        .as_ref()
        .is_some_and(|key| key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return false;
    }
    match feature.data["kind"].as_str() {
        Some("canonical" | "geometry") => feature.key.is_some(),
        Some("tokens") => hashes(&feature.data["tokens"]).is_ok(),
        Some("embedding") => {
            numbers(&feature.data["vector"]).is_ok_and(|vector| {
                vector.len() == 512 && {
                    let norm = vector.iter().map(|v| v * v).sum::<f64>();
                    norm.is_finite() && norm > 1e-12
                }
            }) && feature.data["model"].is_string()
        }
        Some("image" | "sequence" | "audio" | "video") => hashes(&feature.data["hashes"]).is_ok(),
        Some("image-crop") => hashes(&feature.data["tiles"]).is_ok(),
        Some("geopath") => feature.data["coordinates"]
            .as_array()
            .is_some_and(|points| !points.is_empty() && points.len() <= 10000),
        _ => false,
    }
}

fn evidence(difference: f64, explanation: String) -> Evidence {
    Evidence {
        difference,
        explanation,
        left_start: None,
        right_start: None,
        duration: None,
    }
}
fn numbers(value: &serde_json::Value) -> Result<Vec<f64>, String> {
    let values = value.as_array().ok_or("Missing numeric array")?;
    if values.is_empty() || values.len() > 20000 {
        return Err("Invalid feature vector length".into());
    }
    values
        .iter()
        .map(|v| {
            v.as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| "Invalid numeric feature".into())
        })
        .collect()
}
fn hashes(value: &serde_json::Value) -> Result<Vec<u64>, String> {
    let values = value.as_array().ok_or("Missing fingerprint array")?;
    if values.is_empty() || values.len() > 20000 {
        return Err("Invalid fingerprint count".into());
    }
    values
        .iter()
        .map(|v| v.as_u64().ok_or_else(|| "Invalid fingerprint".into()))
        .collect()
}
fn color_difference(a: &serde_json::Value, b: &serde_json::Value) -> f64 {
    match (numbers(a), numbers(b)) {
        (Ok(a), Ok(b)) if a.len() == b.len() => {
            a.iter().zip(&b).map(|(a, b)| (a - b).abs()).sum::<f64>() / a.len() as f64
        }
        _ => 0.0,
    }
}

pub fn compare(
    a: &Feature,
    b: &Feature,
    tolerance: f64,
    ctx: &ScanContext<'_>,
) -> Result<Option<Evidence>, String> {
    ctx.check()?;
    if a.representation != b.representation || a.data["kind"] != b.data["kind"] {
        return Ok(None);
    }
    if !tolerance.is_finite() || tolerance < 0.0 {
        return Err("Invalid tolerance".into());
    }
    let kind = a.data["kind"].as_str().ok_or("Missing feature kind")?;
    if a.key.is_some() && a.key == b.key {
        return Ok(Some(evidence(
            0.0,
            format!("Совпадает представление: {}", a.representation),
        )));
    }
    match kind {
        "canonical" | "geometry" => Ok(None),
        "tokens" => {
            let a: std::collections::BTreeSet<_> = hashes(&a.data["tokens"])?.into_iter().collect();
            let b: std::collections::BTreeSet<_> = hashes(&b.data["tokens"])?.into_iter().collect();
            let intersection = a.intersection(&b).count();
            let union = a.len() + b.len() - intersection;
            let difference = 1.0 - intersection as f64 / union as f64;
            Ok((difference <= tolerance).then(|| {
                evidence(
                    difference,
                    format!(
                        "Пересечение слов: {:.1}% (Jaccard)",
                        (1.0 - difference) * 100.0
                    ),
                )
            }))
        }
        "embedding" => {
            if a.data["model"] != b.data["model"] {
                return Ok(None);
            }
            let a = numbers(&a.data["vector"])?;
            let b = numbers(&b.data["vector"])?;
            if a.len() != b.len() {
                return Ok(None);
            }
            let norm = (a.iter().map(|v| v * v).sum::<f64>()
                * b.iter().map(|v| v * v).sum::<f64>())
            .sqrt();
            if norm <= 1e-12 {
                return Err("Zero-norm embedding".into());
            }
            let cosine =
                (a.iter().zip(&b).map(|(a, b)| a * b).sum::<f64>() / norm).clamp(-1.0, 1.0);
            let difference = 1.0 - cosine;
            Ok((difference <= tolerance).then(|| {
                evidence(
                    difference,
                    format!("Смысловое сходство: cosine={cosine:.4}; не доказательство дубликата"),
                )
            }))
        }
        "image" => {
            if color_difference(&a.data["colors"], &b.data["colors"]) > 0.1_f64.max(tolerance * 2.0)
            {
                return Ok(None);
            }
            let a = hashes(&a.data["hashes"])?;
            let b = hashes(&b.data["hashes"])?;
            let bits = a
                .iter()
                .flat_map(|a| b.iter().map(move |b| (a ^ b).count_ones()))
                .min()
                .unwrap_or(64);
            let difference = bits as f64 / 64.0;
            Ok((difference <= tolerance).then(|| {
                evidence(
                    difference,
                    format!("Повороты/отражения: отличие {bits} из 64 бит"),
                )
            }))
        }
        "image-crop" => {
            let a = hashes(&a.data["tiles"])?;
            let b = hashes(&b.data["tiles"])?;
            let mut used = vec![false; b.len()];
            let mut matched = 0;
            let mut sum = 0.0;
            for a in &a {
                ctx.check()?;
                if let Some((index, bits)) = b
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !used[*i])
                    .map(|(i, b)| (i, (a ^ b).count_ones()))
                    .min_by_key(|(_, bits)| *bits)
                    && bits as f64 / 64.0 <= tolerance.max(2.0 / 64.0)
                {
                    used[index] = true;
                    matched += 1;
                    sum += bits as f64 / 64.0;
                }
            }
            let coverage = matched as f64 / a.len().min(b.len()) as f64;
            Ok((matched>=4&&coverage>=0.12).then(||evidence(sum/matched as f64,format!("Похожий фрагмент: {matched} независимых плиток, покрытие {:.1}%; проверить вручную",coverage*100.0))))
        }
        "sequence" => {
            let ah = hashes(&a.data["hashes"])?;
            let bh = hashes(&b.data["hashes"])?;
            if ah.len() != bh.len()
                || ah.iter().all(|h| *h == 0 || *h == u64::MAX)
                || bh.iter().all(|h| *h == 0 || *h == u64::MAX)
            {
                return Ok(None);
            }
            let ad = a.data["duration"].as_f64().unwrap_or(0.0);
            let bd = b.data["duration"].as_f64().unwrap_or(0.0);
            if ad > 0.0 && (ad - bd).abs() > ad.max(bd) * 0.05 + 0.05 {
                return Ok(None);
            }
            let mut distance = 0.0;
            for (index, (av, bv)) in ah.iter().zip(&bh).enumerate() {
                ctx.check()?;
                distance += (av ^ bv).count_ones() as f64 / 64.0;
                if color_difference(&a.data["colors"][index], &b.data["colors"][index])
                    > 0.1_f64.max(tolerance * 2.0)
                {
                    return Ok(None);
                }
                if let (Some(at), Some(bt)) = (
                    a.data["times"][index].as_f64(),
                    b.data["times"][index].as_f64(),
                ) && (at - bt).abs() > 0.05 + ad.max(bd) * 0.03
                {
                    return Ok(None);
                }
            }
            distance /= ah.len() as f64;
            Ok((distance <= tolerance).then(|| {
                evidence(
                    distance,
                    format!(
                        "{} кадров/страниц в том же порядке; среднее отличие {:.2} бит",
                        ah.len(),
                        distance * 64.0
                    ),
                )
            }))
        }
        "audio" | "video" => temporal(a, b, tolerance, ctx),
        "geopath" => {
            if a.data["segments"] != b.data["segments"] || a.data["types"] != b.data["types"] {
                return Ok(None);
            }
            let a = a.data["coordinates"]
                .as_array()
                .ok_or("Missing coordinates")?;
            let b = b.data["coordinates"]
                .as_array()
                .ok_or("Missing coordinates")?;
            if a.len() != b.len() || a.is_empty() {
                return Ok(None);
            }
            let mut maximum = 0.0_f64;
            for (a, b) in a.iter().zip(b) {
                ctx.check()?;
                let a = numbers(a)?;
                let b = numbers(b)?;
                if a.len() != 2 || b.len() != 2 {
                    return Err("Invalid coordinates".into());
                }
                let dlat = (b[1] - a[1]).to_radians();
                let dlon = (b[0] - a[0]).to_radians();
                let h = (dlat / 2.0).sin().powi(2)
                    + a[1].to_radians().cos()
                        * b[1].to_radians().cos()
                        * (dlon / 2.0).sin().powi(2);
                maximum = maximum.max(12_742_000.0 * h.clamp(0.0, 1.0).sqrt().asin());
            }
            Ok((maximum <= tolerance).then(|| {
                evidence(
                    maximum,
                    format!(
                        "Маршрут: максимальное отклонение {maximum:.2} м; порядок точек сохранён"
                    ),
                )
            }))
        }
        _ => Err(format!("Unsupported feature kind: {kind}")),
    }
}

fn temporal(
    a: &Feature,
    b: &Feature,
    tolerance: f64,
    ctx: &ScanContext<'_>,
) -> Result<Option<Evidence>, String> {
    let ah = hashes(&a.data["hashes"])?;
    let bh = hashes(&b.data["hashes"])?;
    let audio = a.data["kind"] == "audio";
    let astep = a.data["step"]
        .as_f64()
        .filter(|s| s.is_finite() && *s > 0.0)
        .ok_or("Missing timeline step")?;
    let bstep = b.data["step"]
        .as_f64()
        .filter(|s| s.is_finite() && *s > 0.0)
        .ok_or("Missing timeline step")?;
    let step = astep.max(bstep);
    // Generate uniform nearest-neighbour indexes on the common step.
    let ai: Vec<_> = (0..((ah.len() as f64 * astep / step).floor() as usize))
        .map(|i| ((i as f64 * step / astep).round() as usize).min(ah.len() - 1))
        .collect();
    let bi: Vec<_> = (0..((bh.len() as f64 * bstep / step).floor() as usize))
        .map(|i| ((i as f64 * step / bstep).round() as usize).min(bh.len() - 1))
        .collect();
    let _ = (&ai, &bi);
    let fragment = a.representation.ends_with("fragment")
        || a.data["sampled"] == true
        || b.data["sampled"] == true;
    if !fragment {
        let field = if audio { "active_duration" } else { "duration" };
        let ad = a.data[field].as_f64().unwrap_or(ah.len() as f64 * astep);
        let bd = b.data[field].as_f64().unwrap_or(bh.len() as f64 * bstep);
        if (ad - bd).abs() > 0.75_f64.max(ad.max(bd) * 0.08) {
            return Ok(None);
        }
    }
    let min_length = ai.len().min(bi.len());
    let minimum = (if audio { 8 } else { 4 }).max((min_length as f64 * 0.85).ceil() as usize);
    if min_length < minimum {
        return Ok(None);
    }
    let mut best: Option<(f64, usize, usize, usize)> = None;
    for offset in -(bi.len() as isize)..ai.len() as isize {
        ctx.check()?;
        let start_a = offset.max(0) as usize;
        let start_b = (-offset).max(0) as usize;
        let count = (ai.len() - start_a).min(bi.len() - start_b);
        if count < minimum {
            continue;
        }
        let mut sum = 0.0;
        let mut wrong = 0;
        for position in 0..count {
            ctx.check()?;
            let ia = ai[start_a + position];
            let ib = bi[start_b + position];
            sum += (ah[ia] ^ bh[ib]).count_ones() as f64 / 64.0;
            if audio {
                if let (Some(a), Some(b)) = (
                    a.data["dominants"][ia].as_f64(),
                    b.data["dominants"][ib].as_f64(),
                ) && (a - b).abs() / (a + b + 8.0) > 0.12
                {
                    wrong += 1;
                }
            } else if color_difference(&a.data["colors"][ia], &b.data["colors"][ib])
                > 0.12_f64.max(tolerance * 2.0)
            {
                wrong += 1;
            }
            if sum > tolerance * count as f64 || wrong as f64 > count as f64 * 0.2 {
                break;
            }
        }
        let difference = sum / count as f64;
        if difference <= tolerance
            && wrong as f64 <= count as f64 * 0.2
            && best.is_none_or(|(old, _, _, _)| difference < old)
        {
            best = Some((difference, start_a, start_b, count));
        }
    }
    Ok(best.map(|(difference,ia,ib,count)|{
        let left_start=a.data["times"][ai[ia]].as_f64().unwrap_or(ai[ia] as f64*astep);
        let right_start=b.data["times"][bi[ib]].as_f64().unwrap_or(bi[ib] as f64*bstep);
        let duration=count as f64*step;
        Evidence {difference,left_start:Some(left_start),right_start:Some(right_start),duration:Some(duration),
            explanation:format!("{}: {:.2} с с {:.2}/{:.2} с; среднее отличие {:.1} бит; точность времени ±{step:.2} с",if fragment {"Совпавший фрагмент"} else {"Сходная запись"},duration,left_start,right_start,difference*64.0)}
    }))
}

fn cacheable(path: &Path, method: &str) -> bool {
    if !method.starts_with("sqlite-") {
        return true;
    }
    ["-wal", "-journal"].iter().all(|suffix| {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        !PathBuf::from(name).exists()
    })
}

type PreparedFeatures =
    std::collections::HashMap<PathBuf, Result<(crate::exact::FileRecord, Feature), String>>;

fn prepare_semantic(
    paths: &[PathBuf],
    method: &str,
    cache_kind: &str,
    ctx: &ScanContext<'_>,
) -> Result<PreparedFeatures, String> {
    let mut output = PreparedFeatures::new();
    let mut pending = Vec::new();
    for path in paths {
        ctx.check()?;
        match crate::exact::snapshot(path).map_err(|e| e.to_string()) {
            Ok(record) => {
                let cached = ctx
                    .cached(&record, cache_kind, 1)
                    .and_then(|bytes| serde_json::from_slice::<Feature>(&bytes).ok())
                    .filter(|feature| valid_feature(feature, method));
                if let Some(feature) = cached {
                    output.insert(path.clone(), Ok((record, feature)));
                } else {
                    pending.push(record);
                }
            }
            Err(error) => {
                output.insert(path.clone(), Err(error));
            }
        }
    }
    if pending.is_empty() {
        return Ok(output);
    }
    let request: Vec<_> = pending.iter().map(|record| record.path.clone()).collect();
    let response = crate::helper::invoke_batch(&request, method, ctx);
    ctx.check()?;
    for (index, record) in pending.into_iter().enumerate() {
        let result = (|| -> Result<Feature, String> {
            let values = response
                .as_ref()
                .map_err(Clone::clone)?
                .as_array()
                .ok_or("Invalid batch response")?;
            if values.len() != request.len()
                || values[index]["path"]
                    != serde_json::to_value(&record.path).map_err(|e| e.to_string())?
            {
                return Err("Batch response path mismatch".into());
            }
            if let Some(error) = values[index]["error"].as_str() {
                return Err(error.into());
            }
            let feature: Feature = serde_json::from_value(values[index]["feature"].clone())
                .map_err(|e| e.to_string())?;
            if !valid_feature(&feature, method) {
                return Err("Invalid batch representation".into());
            }
            record.validate().map_err(|e| e.to_string())?;
            ctx.store(
                &record,
                cache_kind,
                1,
                &serde_json::to_vec(&feature).map_err(|e| e.to_string())?,
            );
            Ok(feature)
        })();
        output.insert(record.path.clone(), result.map(|feature| (record, feature)));
    }
    Ok(output)
}

pub fn analyze(
    root: &Path,
    method: &str,
    tolerance: f64,
    ctx: &ScanContext<'_>,
) -> Result<AnalysisResult, String> {
    let descriptor = methods()
        .into_iter()
        .find(|m| m.id == method)
        .ok_or_else(|| format!("Unknown method: {method}"))?;
    if !tolerance.is_finite() || tolerance < 0.0 || (method != "geo-route" && tolerance > 1.0) {
        return Err("Invalid method tolerance".into());
    }
    let (paths, warnings) = crate::job::inventory(root, |_| true, ctx)?;
    let paths: Vec<_> = paths
        .into_iter()
        .filter(|path| {
            descriptor.extensions.iter().any(|e| {
                path.extension()
                    .is_some_and(|v| v.to_string_lossy().eq_ignore_ascii_case(e))
            })
        })
        .collect();
    let signature = crate::helper::signature(method)?;
    let cache_kind = format!("feature:{method}:{signature}");
    let mut result = AnalysisResult {
        method: method.into(),
        skipped: warnings,
        ..Default::default()
    };
    let mut features: Vec<(crate::exact::FileRecord, Feature)> = Vec::new();
    let mut identities: std::collections::HashMap<u64, Vec<PathBuf>> = Default::default();
    let mut feature_bytes = 0_usize;
    ctx.report(Stage::Decoding, 0, paths.len())?;
    for (chunk_index, chunk) in paths.chunks(8).enumerate() {
        let mut prepared = if method.starts_with("semantic-") {
            prepare_semantic(chunk, method, &cache_kind, ctx)?
        } else {
            PreparedFeatures::new()
        };
        for (offset, path) in chunk.iter().enumerate() {
            let index = chunk_index * 8 + offset;
            ctx.check()?;
            let operation = (|| -> Result<(), String> {
                let record = crate::exact::snapshot(path).map_err(|e| e.to_string())?;
                let aliases = identities.entry(record.identity_key()).or_default();
                if aliases
                    .iter()
                    .any(|path| same_file::is_same_file(path, &record.path).unwrap_or(false))
                {
                    return Ok(());
                }
                aliases.push(record.path.clone());
                let feature = if method.starts_with("semantic-") {
                    let (original, feature) =
                        prepared.remove(path).ok_or("Missing prepared feature")??;
                    original.validate().map_err(|e| e.to_string())?;
                    feature
                } else {
                    let cached = if cacheable(path, method) {
                        ctx.cached(&record, &cache_kind, 1)
                            .and_then(|bytes| serde_json::from_slice::<Feature>(&bytes).ok())
                            .filter(|feature| valid_feature(feature, method))
                    } else {
                        None
                    };
                    if let Some(feature) = cached {
                        feature
                    } else {
                        let value =
                            crate::helper::invoke("extract", Some(method), Some(path), ctx)?;
                        let feature: Feature =
                            serde_json::from_value(value).map_err(|e| e.to_string())?;
                        if !valid_feature(&feature, method) {
                            return Err("Invalid extracted representation".into());
                        }
                        record.validate().map_err(|e| e.to_string())?;
                        if cacheable(path, method)
                            && let Ok(bytes) = serde_json::to_vec(&feature)
                        {
                            ctx.store(&record, &cache_kind, 1, &bytes);
                        }
                        feature
                    }
                };
                record.validate().map_err(|e| e.to_string())?;
                result
                    .descriptions
                    .insert(path.clone(), feature.description.clone());
                feature_bytes += serde_json::to_vec(&feature)
                    .map_err(|e| e.to_string())?
                    .len();
                features.push((record, feature));
                Ok(())
            })();
            ctx.check()?;
            if feature_bytes > 128 * 1024 * 1024 {
                return Err("Признаки заняли более 128 МиБ: сузьте папку или фильтры".into());
            }
            if let Err(error) = operation {
                result.skipped.push(format!("{}: {error}", path.display()));
            }
            ctx.report(Stage::Decoding, index + 1, paths.len())?;
        }
    }
    let count = features.len();
    result.scanned = count;
    ctx.report(Stage::Comparing, 0, count)?;
    let mut canonical: std::collections::HashMap<&str, Vec<usize>> = Default::default();
    let indexed_field = match features.first().and_then(|(_, f)| f.data["kind"].as_str()) {
        Some("image" | "audio" | "video") => Some("hashes"),
        Some("image-crop") => Some("tiles"),
        _ => None,
    };
    // Large timelines fall back to exhaustive comparison rather than growing an unbounded tree.
    let indexed_field = indexed_field.filter(|field| {
        features
            .iter()
            .map(|(_, f)| f.data[*field].as_array().map_or(0, Vec::len))
            .sum::<usize>()
            <= 250000
    });
    let mut owners = Vec::new();
    let mut indexed_hashes = Vec::new();
    for (index, (_, feature)) in features.iter().enumerate() {
        ctx.check()?;
        if feature.data["kind"] == "canonical"
            && let Some(key) = feature.key.as_deref()
        {
            canonical.entry(key).or_default().push(index);
        }
        if let Some(field) = indexed_field {
            for hash in hashes(&feature.data[field])? {
                indexed_hashes.push(hash);
                owners.push(index);
            }
        }
    }
    let index_tree = if indexed_field.is_some() {
        Some(crate::hamming::Index::new(indexed_hashes, ctx)?)
    } else {
        None
    };
    let embedding_index = if features
        .first()
        .is_some_and(|(_, feature)| feature.data["kind"] == "embedding")
    {
        Some(crate::embedding::Index::new(
            features
                .iter()
                .map(|(_, feature)| numbers(&feature.data["vector"]))
                .collect::<Result<Vec<_>, _>>()?,
            ctx,
        )?)
    } else {
        None
    };
    for index in 0..count {
        ctx.report(Stage::Comparing, index, count)?;
        let feature = &features[index].1;
        let candidates: Vec<usize> = if feature.data["kind"] == "canonical" {
            if let Some(group) = feature.key.as_deref().and_then(|key| canonical.get(key))
                && group[0] == index
            {
                group.iter().copied().skip(1).collect()
            } else {
                vec![]
            }
        } else if let Some(tree) = &embedding_index {
            tree.within(index, tolerance, ctx)?
                .into_iter()
                .filter(|other| *other > index)
                .collect()
        } else if let (Some(tree), Some(field)) = (&index_tree, indexed_field) {
            let mut candidates = std::collections::BTreeSet::new();
            let unique: std::collections::BTreeSet<_> =
                hashes(&feature.data[field])?.into_iter().collect();
            for hash in unique {
                for entry in tree.within(
                    hash,
                    (tolerance.max(if field == "tiles" { 2.0 / 64.0 } else { 0.0 }) * 64.0).ceil()
                        as u32,
                    ctx,
                )? {
                    if owners[entry] > index {
                        candidates.insert(owners[entry]);
                    }
                }
            }
            candidates.into_iter().collect()
        } else {
            (index + 1..count).collect()
        };
        for other in candidates {
            ctx.check()?;
            let (first, a) = &features[index];
            let (second, b) = &features[other];
            if let Some(evidence) = compare(a, b, tolerance, ctx)? {
                if first.validate().is_err() || second.validate().is_err() {
                    result
                        .skipped
                        .push("Файлы изменились во время сравнения; запустите поиск заново".into());
                    continue;
                }
                if result.matches.len() >= 50000 {
                    return Err("Слишком много совпадений: сузьте папку или фильтры".into());
                }
                result
                    .groups
                    .push(vec![first.path.clone(), second.path.clone()]);
                result.matches.push(Match {
                    left: first.path.clone(),
                    right: second.path.clone(),
                    status: if method.starts_with("semantic-") {
                        "semantic"
                    } else if evidence.duration.is_some() {
                        "temporal"
                    } else {
                        "representation"
                    }
                    .into(),
                    evidence,
                });
            }
        }
    }
    let mut changed = std::collections::HashSet::new();
    for (record, _) in &features {
        ctx.check()?;
        if let Err(error) = record.validate() {
            changed.insert(record.path.clone());
            result
                .skipped
                .push(format!("{}: {error}", record.path.display()));
        }
    }
    result.scanned = result.scanned.saturating_sub(changed.len());
    result
        .matches
        .retain(|m| !changed.contains(&m.left) && !changed.contains(&m.right));
    result.groups = result
        .matches
        .iter()
        .map(|m| vec![m.left.clone(), m.right.clone()])
        .collect();
    result
        .descriptions
        .retain(|path, _| !changed.contains(path));
    ctx.report(Stage::Comparing, count, count)?;
    result.cache_hits = ctx.cache_hits.load(std::sync::atomic::Ordering::Relaxed);
    if let Some(note) = &ctx.cache_note {
        result.skipped.push(note.clone());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feature(kind: &str, data: serde_json::Value) -> Feature {
        Feature {
            key: None,
            representation: kind.into(),
            description: kind.into(),
            data,
        }
    }
    #[test]
    fn normalized_text_and_semantic_embeddings_have_distinct_match_evidence() {
        let a = feature(
            "text-similar",
            serde_json::json!({"kind":"tokens","tokens":[1,2,3]}),
        );
        let b = feature(
            "text-similar",
            serde_json::json!({"kind":"tokens","tokens":[1,2,3,4]}),
        );
        let evidence = compare(&a, &b, 0.3, &ScanContext::default())
            .unwrap()
            .unwrap();
        assert!((evidence.difference - 0.25).abs() < 1e-8);
        assert!(
            compare(&a, &b, 0.1, &ScanContext::default())
                .unwrap()
                .is_none()
        );
        let a = feature(
            "semantic-image",
            serde_json::json!({"kind":"embedding","vector":[1.0,0.0],"model":"same"}),
        );
        let b = feature(
            "semantic-image",
            serde_json::json!({"kind":"embedding","vector":[0.0,1.0],"model":"same"}),
        );
        assert!(
            compare(&a, &a, 0.1, &ScanContext::default())
                .unwrap()
                .is_some()
        );
        assert!(
            compare(&a, &b, 0.1, &ScanContext::default())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn timeline_fragment_reports_offsets_and_rejects_reversed_order() {
        let hashes: Vec<_> = (0..12_u64)
            .map(|i| 0x1a2b3c4d5e6f7890_u64.rotate_left(i as u32 * 3))
            .collect();
        let a = feature(
            "audio-fragment",
            serde_json::json!({"kind":"audio","hashes":hashes,"step":0.25,"times":(0..12).map(|i|i as f64*0.25).collect::<Vec<_>>()}),
        );
        let mut longer = vec![123, 456];
        longer.extend(hashes.clone());
        longer.extend([789, 987]);
        let b = feature(
            "audio-fragment",
            serde_json::json!({"kind":"audio","hashes":longer,"step":0.25,"times":(0..16).map(|i|i as f64*0.25).collect::<Vec<_>>()}),
        );
        let matched = compare(&a, &b, 0.01, &ScanContext::default())
            .unwrap()
            .unwrap();
        assert_eq!(matched.left_start, Some(0.0));
        assert_eq!(matched.right_start, Some(0.5));
        assert_eq!(matched.duration, Some(3.0));
        let reversed = feature(
            "audio-fragment",
            serde_json::json!({"kind":"audio","hashes":hashes.into_iter().rev().collect::<Vec<_>>(),"step":0.25}),
        );
        assert!(
            compare(&a, &reversed, 0.01, &ScanContext::default())
                .unwrap()
                .is_none()
        );
    }
}
