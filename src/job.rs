//! Shared scan lifecycle and filter settings.
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

pub const CANCELLED: &str = "Поиск отменён";

#[derive(Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);
impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Inventory,
    Reading,
    Decoding,
    Comparing,
}
impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Inventory => "Поиск файлов",
            Self::Reading => "Чтение файлов",
            Self::Decoding => "Декодирование",
            Self::Comparing => "Сравнение",
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub stage: Stage,
    pub done: usize,
    pub total: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanOptions {
    pub excluded_dirs: Vec<PathBuf>,
    pub patterns: Vec<String>,
    pub extensions: Vec<String>,
    pub min_size: u64,
    pub protected_dirs: Vec<PathBuf>,
    pub timeout: Duration,
    pub cache_enabled: bool,
    pub force_refresh: bool,
    pub export_path: Option<PathBuf>,
}
impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            excluded_dirs: vec![],
            patterns: vec![],
            extensions: vec![],
            min_size: 0,
            protected_dirs: vec![],
            timeout: Duration::from_secs(30),
            cache_enabled: false,
            force_refresh: false,
            export_path: None,
        }
    }
}
impl ScanOptions {
    pub fn validate(&mut self) -> Result<(), String> {
        if self.timeout.is_zero() || self.timeout > Duration::from_secs(3600) {
            return Err("Timeout must be greater than zero and at most 3600 seconds".into());
        }
        self.excluded_dirs = self
            .excluded_dirs
            .iter()
            .map(|path| {
                let canonical = path
                    .canonicalize()
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                if !canonical.is_dir() {
                    return Err(format!("Not a folder: {}", path.display()));
                }
                Ok(canonical)
            })
            .collect::<Result<Vec<_>, String>>()?;
        crate::protection::ProtectionPolicy::new(&self.protected_dirs)?;
        if self
            .patterns
            .iter()
            .any(|p| p.is_empty() || p.len() > 1024 || p.contains(['[', ']', '{', '}']))
        {
            return Err("Masks support only * and ? (maximum 1024 bytes)".into());
        }
        self.extensions = self
            .extensions
            .iter()
            .map(|s| s.trim().trim_start_matches('.').to_lowercase())
            .collect();
        if self
            .extensions
            .iter()
            .any(|s| s.is_empty() || s.contains(['/', '\\', '*', '?']))
        {
            return Err("Invalid excluded extension".into());
        }
        Ok(())
    }
    pub fn excludes_dir(&self, path: &Path) -> bool {
        if self.excluded_dirs.is_empty() {
            return false;
        }
        let path = crate::protection::resolved_path(path).unwrap_or_else(|_| path.to_path_buf());
        self.excluded_dirs
            .iter()
            .any(|root| crate::protection::contains(root, &path))
    }
    pub fn includes_file(&self, root: &Path, path: &Path, size: u64) -> bool {
        if size < self.min_size || self.excludes_dir(path) {
            return false;
        }
        let extension = path
            .extension()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if self.extensions.contains(&extension) {
            return false;
        }
        let relative = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        !self.patterns.iter().any(|pattern| {
            let pattern = pattern.replace('\\', "/");
            wildcard(
                &pattern,
                if pattern.contains('/') {
                    &relative
                } else {
                    &name
                },
            )
        })
    }
}

fn wildcard(pattern: &str, value: &str) -> bool {
    let normalized = |s: &str| {
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s.to_string()
        }
    };
    let pattern: Vec<_> = normalized(pattern).chars().collect();
    let value: Vec<_> = normalized(value).chars().collect();
    let (mut p, mut v, mut star, mut retry) = (0, 0, None, 0);
    while v < value.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == value[v]) {
            p += 1;
            v += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            retry = v;
        } else if let Some(index) = star {
            retry += 1;
            v = retry;
            p = index + 1;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

pub fn inventory(
    root: &Path,
    include: fn(&Path) -> bool,
    ctx: &ScanContext<'_>,
) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    ctx.report(Stage::Inventory, 0, 0)?;
    if !root.is_dir() {
        return Err(format!("Folder does not exist: {}", root.display()));
    }
    let mut paths = Vec::new();
    let mut warnings = Vec::new();
    let mut visited = 0;
    let walk = walkdir::WalkDir::new(root)
        .follow_links(false)
        .follow_root_links(false)
        .into_iter()
        .filter_entry(|entry| {
            !ctx.cancel.is_cancelled() && !ctx.options.excludes_dir(entry.path())
        });
    for entry in walk {
        ctx.check()?;
        match entry {
            Ok(entry) if entry.file_type().is_file() && include(entry.path()) => {
                match entry.metadata() {
                    Ok(meta) if ctx.options.includes_file(root, entry.path(), meta.len()) => {
                        paths.push(entry.into_path())
                    }
                    Ok(_) => {}
                    Err(error) => warnings.push(error.to_string()),
                }
            }
            Ok(_) => {}
            Err(error) => warnings.push(error.to_string()),
        }
        visited += 1;
        ctx.report(Stage::Inventory, visited, 0)?;
    }
    paths.sort();
    ctx.report(Stage::Inventory, visited, visited)?;
    Ok((paths, warnings))
}

pub struct ScanContext<'a> {
    pub cancel: CancelToken,
    pub options: ScanOptions,
    notify: &'a (dyn Fn(Progress) + Sync),
    pub cache: Option<Arc<crate::cache::Cache>>,
    pub cache_hits: std::sync::atomic::AtomicUsize,
    pub cache_note: Option<String>,
}
fn silent(_: Progress) {}
impl Default for ScanContext<'_> {
    fn default() -> Self {
        Self {
            cancel: CancelToken::default(),
            options: ScanOptions::default(),
            notify: &silent,
            cache: None,
            cache_hits: std::sync::atomic::AtomicUsize::new(0),
            cache_note: None,
        }
    }
}
impl<'a> ScanContext<'a> {
    pub fn new(
        options: ScanOptions,
        cancel: CancelToken,
        notify: &'a (dyn Fn(Progress) + Sync),
    ) -> Self {
        let (cache, cache_note) = if options.cache_enabled {
            match crate::cache::default_cache() {
                Ok(cache) => (Some(Arc::new(cache)), None),
                Err(e) => (None, Some(format!("Кеш недоступен; поиск без кеша: {e}"))),
            }
        } else {
            (None, None)
        };
        Self {
            options,
            cancel,
            notify,
            cache,
            cache_hits: std::sync::atomic::AtomicUsize::new(0),
            cache_note,
        }
    }
    pub fn check(&self) -> Result<(), String> {
        if self.cancel.is_cancelled() {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }
    pub fn cached(
        &self,
        record: &crate::exact::FileRecord,
        kind: &str,
        version: i32,
    ) -> Option<Vec<u8>> {
        if self.options.force_refresh {
            return None;
        }
        let value = self.cache.as_ref()?.get(record, kind, version)?;
        self.cache_hits.fetch_add(1, Ordering::Relaxed);
        Some(value)
    }
    pub fn store(&self, record: &crate::exact::FileRecord, kind: &str, version: i32, bytes: &[u8]) {
        if let Some(cache) = &self.cache {
            cache.put(record, kind, version, bytes);
        }
    }
    pub fn check_io(&self) -> io::Result<()> {
        self.check().map_err(io::Error::other)
    }
    pub fn report(&self, stage: Stage, done: usize, total: usize) -> Result<(), String> {
        self.check()?;
        (self.notify)(Progress { stage, done, total });
        self.check()
    }
}
pub struct CancellableReader<'a, R> {
    pub inner: R,
    pub context: &'a ScanContext<'a>,
}
impl<R: Read> Read for CancellableReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.context.check_io()?;
        let count = buffer.len().min(64 * 1024);
        let read = self.inner.read(&mut buffer[..count])?;
        self.context.check_io()?;
        Ok(read)
    }
}
impl<R: Seek> Seek for CancellableReader<'_, R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.context.check_io()?;
        self.inner.seek(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inventory_excludes_entire_folders_and_can_be_cancelled_during_walk() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir(&cache).unwrap();
        std::fs::write(cache.join("skip"), b"skip").unwrap();
        let kept = dir.path().join("kept");
        std::fs::write(&kept, b"keep").unwrap();
        let mut options = ScanOptions {
            excluded_dirs: vec![cache],
            ..Default::default()
        };
        options.validate().unwrap();
        let context = ScanContext::new(options, CancelToken::default(), &silent);
        let (paths, _) = inventory(dir.path(), |_| true, &context).unwrap();
        assert_eq!(paths, vec![kept]);
        let cancel = CancelToken::default();
        let clone = cancel.clone();
        let notify = |p: Progress| {
            if p.done > 0 {
                clone.cancel();
            }
        };
        let context = ScanContext::new(ScanOptions::default(), cancel, &notify);
        assert!(inventory(dir.path(), |_| true, &context).is_err());
    }
    #[test]
    fn callback_can_cancel_and_reader_does_not_retry_interrupted_forever() {
        let token = CancelToken::default();
        let copy = token.clone();
        let notify = |_: Progress| copy.cancel();
        let ctx = ScanContext::new(ScanOptions::default(), token, &notify);
        assert!(ctx.report(Stage::Reading, 0, 1).is_err());
        let mut reader = CancellableReader {
            inner: io::Cursor::new(b"bytes"),
            context: &ctx,
        };
        let mut bytes = Vec::new();
        assert!(reader.read_to_end(&mut bytes).is_err());
        assert!(bytes.is_empty());
    }
    #[test]
    fn filters_match_names_relative_paths_extensions_sizes_and_folder_boundaries() {
        let root = tempfile::tempdir().unwrap();
        let excluded = root.path().join("cache");
        std::fs::create_dir(&excluded).unwrap();
        let mut options = ScanOptions {
            excluded_dirs: vec![excluded.clone()],
            patterns: vec!["*.tmp".into(), "nested/private?.*".into()],
            extensions: vec![".BAK".into()],
            min_size: 10,
            ..Default::default()
        };
        options.validate().unwrap();
        assert!(options.excludes_dir(&excluded.join("nested")));
        assert!(!options.excludes_dir(&root.path().join("cache-other")));
        for (name, size) in [
            ("file.tmp", 10),
            ("file.bak", 12),
            ("nested/private1.png", 10),
            ("small", 9),
        ] {
            assert!(
                !options.includes_file(root.path(), &root.path().join(name), size),
                "included {name}"
            );
        }
        assert!(options.includes_file(root.path(), &root.path().join("nested/public.png"), 10));
        options.patterns.push("[invalid".into());
        assert!(options.validate().is_err());
    }
}
