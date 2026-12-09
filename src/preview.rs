//! Bounded background previews. Native textures are created only by the UI.
use std::path::PathBuf;
pub struct RawPreview {
    pub path: PathBuf,
    pub generation: u64,
    pub rgba: Option<(Vec<u8>, u32, u32)>,
    pub details: String,
    pub pixels: u64,
    pub bytes: u64,
}

#[derive(Clone)]
struct Request {
    path: PathBuf,
    generation: u64,
    cancel: crate::job::CancelToken,
}
pub struct Service {
    generation: u64,
    cancel: crate::job::CancelToken,
    requests: Option<std::sync::mpsc::SyncSender<Request>>,
    responses: Option<std::sync::mpsc::Receiver<RawPreview>>,
    pending: std::collections::HashSet<PathBuf>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Service {
    pub fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Request>(32);
        let (out, results) = std::sync::mpsc::sync_channel(8);
        let worker = std::thread::spawn(move || {
            while let Ok(request) = rx.recv() {
                if request.cancel.is_cancelled() {
                    continue;
                }
                let preview = decode(&request);
                if !request.cancel.is_cancelled() && out.send(preview).is_err() {
                    break;
                }
            }
        });
        Self {
            generation: 0,
            cancel: Default::default(),
            requests: Some(tx),
            responses: Some(results),
            pending: Default::default(),
            worker: Some(worker),
        }
    }
    pub fn invalidate(&mut self) {
        self.cancel.cancel();
        self.cancel = Default::default();
        self.generation = self.generation.wrapping_add(1);
        self.pending.clear();
    }
    pub fn request(&mut self, path: &std::path::Path) -> bool {
        if self.pending.len() >= 32 || self.pending.contains(path) {
            return false;
        }
        let request = Request {
            path: path.to_path_buf(),
            generation: self.generation,
            cancel: self.cancel.clone(),
        };
        if self
            .requests
            .as_ref()
            .is_some_and(|sender| sender.try_send(request).is_ok())
        {
            self.pending.insert(path.to_path_buf());
            true
        } else {
            false
        }
    }
    pub fn poll(&mut self) -> Vec<RawPreview> {
        let mut ready = Vec::new();
        if let Some(receiver) = &self.responses {
            while let Ok(result) = receiver.try_recv() {
                if result.generation == self.generation {
                    self.pending.remove(&result.path);
                    ready.push(result);
                }
            }
        }
        ready
    }
    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.responses.take();
        self.requests.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn decode(request: &Request) -> RawPreview {
    let mut result = RawPreview {
        path: request.path.clone(),
        generation: request.generation,
        rgba: None,
        details: String::new(),
        pixels: 0,
        bytes: 0,
    };
    let metadata = std::fs::metadata(&request.path);
    result.bytes = metadata.map(|m| m.len()).unwrap_or(0);
    result.details = format!(
        "{:.1} КБ\n{}",
        result.bytes as f64 / 1024.0,
        request.path.display()
    );
    let context = crate::job::ScanContext::new(Default::default(), request.cancel.clone(), &|_| {});
    let image = (|| -> Result<image::DynamicImage, String> {
        let file = std::fs::File::open(&request.path).map_err(|e| e.to_string())?;
        let reader = crate::job::CancellableReader {
            inner: file,
            context: &context,
        };
        let mut reader = image::ImageReader::new(std::io::BufReader::new(reader))
            .with_guessed_format()
            .map_err(|e| e.to_string())?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        reader.decode().map_err(|e| e.to_string())
    })();
    match image {
        Ok(image) => {
            result.pixels = u64::from(image.width()) * u64::from(image.height());
            result.details = format!(
                "{} × {} px · {:?}\n{}",
                image.width(),
                image.height(),
                image.color(),
                result.details
            );
            if !request.cancel.is_cancelled() {
                let rgba = image.thumbnail(480, 360).to_rgba8();
                result.rgba = Some((rgba.as_raw().clone(), rgba.width(), rgba.height()));
            }
        }
        Err(error) => {
            let extension = request
                .path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            let supported = crate::content::methods()
                .iter()
                .any(|method| method.extensions.iter().any(|ext| ext == &extension));
            let helper_preview = if supported && !request.cancel.is_cancelled() {
                crate::helper::invoke("thumbnail", None, Some(&request.path), &context)
            } else {
                Err("No preview decoder".into())
            };
            if let Ok(preview) = helper_preview {
                if let Some(text) = preview["description"].as_str() {
                    result.details = format!("{text}\n{}", request.path.display());
                }
                if let Some(encoded) = preview["png"].as_str() {
                    use base64::Engine;
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded)
                        && let Ok(image) = image::load_from_memory(&bytes)
                    {
                        let rgba = image.to_rgba8();
                        result.rgba = Some((rgba.as_raw().clone(), rgba.width(), rgba.height()));
                    }
                }
                return result;
            }
            let media = crate::video::is_video(&request.path)
                || [
                    "mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "wma", "aiff", "ape", "wv",
                    "heic", "heif", "avif", "jxl", "jp2", "j2k", "psd", "exr", "hdr", "tga", "dds",
                    "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "pef",
                ]
                .contains(&extension.as_str());
            if media && !request.cancel.is_cancelled() {
                if let Ok(tool) = crate::helper::tool("ffmpeg") {
                    let output = crate::process::run(
                        std::process::Command::new(tool)
                            .args([
                                "-v",
                                "error",
                                "-nostdin",
                                "-protocol_whitelist",
                                "file",
                                "-i",
                            ])
                            .arg(&request.path)
                            .args([
                                "-frames:v",
                                "1",
                                "-vf",
                                "scale=480:360:force_original_aspect_ratio=decrease",
                                "-f",
                                "image2pipe",
                                "-vcodec",
                                "png",
                                "pipe:1",
                            ]),
                        &context,
                        std::time::Duration::from_secs(5),
                    );
                    if let Ok(output) = output
                        && output.status.success()
                        && let Ok(image) = image::load_from_memory(&output.stdout)
                    {
                        let rgba = image.into_rgba8();
                        result.rgba = Some((rgba.as_raw().clone(), rgba.width(), rgba.height()));
                    }
                }
            } else if crate::engine::is_image(&request.path) {
                result.details =
                    format!("Не удалось загрузить превью: {error}\n{}", result.details);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_queue_is_bounded_and_stale_generation_is_not_published() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        image::GrayImage::new(8, 8).save(&path).unwrap();
        let mut service = Service::new();
        assert!(service.request(&path));
        service.invalidate();
        assert!(service.request(&path));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut results = Vec::new();
        while results.is_empty() && std::time::Instant::now() < deadline {
            results = service.poll();
            std::thread::yield_now();
        }
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].generation, 1);
        assert!(results[0].rgba.is_some());
        for i in 0..1000 {
            service.request(&dir.path().join(i.to_string()));
        }
        assert!(service.pending.len() <= 32);
    }
}
