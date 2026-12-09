use crate::exact::FileRecord;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::sync::Mutex;

pub struct Cache {
    connection: Mutex<Connection>,
    writes: std::sync::atomic::AtomicUsize,
}
impl Cache {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let connection = Connection::open(path).map_err(|e| e.to_string())?;
        connection
            .busy_timeout(std::time::Duration::from_millis(200))
            .map_err(|e| e.to_string())?;
        connection.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA max_page_count=65536;
            CREATE TABLE IF NOT EXISTS features(path TEXT NOT NULL,stamp TEXT NOT NULL,kind TEXT NOT NULL,version INTEGER NOT NULL,payload BLOB NOT NULL,used INTEGER NOT NULL,PRIMARY KEY(path,kind,version));
            CREATE INDEX IF NOT EXISTS features_used ON features(used);").map_err(|e| e.to_string())?;
        Ok(Self {
            connection: Mutex::new(connection),
            writes: std::sync::atomic::AtomicUsize::new(0),
        })
    }
    pub fn get(&self, record: &FileRecord, kind: &str, version: i32) -> Option<Vec<u8>> {
        record.validate().ok()?;
        let path = record
            .path
            .canonicalize()
            .ok()?
            .to_string_lossy()
            .into_owned();
        let connection = self.connection.lock().ok()?;
        let value: Option<Vec<u8>> = connection.query_row("SELECT payload FROM features WHERE path=?1 AND stamp=?2 AND kind=?3 AND version=?4",
            params![path,record.cache_stamp(),kind,version], |row| row.get(0)).optional().ok()?;
        if value.is_some() {
            let _ = connection.execute(
                "UPDATE features SET used=unixepoch() WHERE path=?1 AND kind=?2 AND version=?3",
                params![path, kind, version],
            );
        }
        record.validate().ok()?;
        value
    }
    pub fn put(&self, record: &FileRecord, kind: &str, version: i32, bytes: &[u8]) {
        if bytes.len() > 1024 * 1024 || record.validate().is_err() {
            return;
        }
        let Ok(path) = record.path.canonicalize() else {
            return;
        };
        let Ok(connection) = self.connection.lock() else {
            return;
        };
        let _ = connection.execute(
            "INSERT OR REPLACE INTO features VALUES(?1,?2,?3,?4,?5,unixepoch())",
            params![
                path.to_string_lossy(),
                record.cache_stamp(),
                kind,
                version,
                bytes
            ],
        );
        // Keep at most 50000 rows and ~128 MiB of useful feature payloads.
        if !self
            .writes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .is_multiple_of(128)
        {
            return;
        }
        let size = connection
            .query_row(
                "SELECT count(*),coalesce(sum(length(payload)),0) FROM features",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .ok();
        if size.is_some_and(|(count, size)| count > 50000 || size > 128 * 1024 * 1024) {
            let _ = connection.execute("DELETE FROM features WHERE rowid IN (SELECT rowid FROM features ORDER BY used LIMIT max(1,(SELECT count(*)/5 FROM features)))", []);
        }
    }
    pub fn clear(&self) -> Result<(), String> {
        self.connection
            .lock()
            .map_err(|e| e.to_string())?
            .execute_batch("DELETE FROM features; VACUUM;")
            .map_err(|e| e.to_string())
    }
}

pub fn default_cache() -> Result<Cache, String> {
    Cache::open(&crate::settings::home().join("cache.sqlite"))
}
pub fn clear_default() -> Result<(), String> {
    match default_cache() {
        Ok(cache) => cache.clear(),
        Err(_) => {
            let path = crate::settings::home().join("cache.sqlite");
            if path.exists() {
                std::fs::rename(
                    &path,
                    path.with_extension(format!(
                        "corrupt-{}.bak",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_nanos()
                    )),
                )
                .map_err(|e| e.to_string())?;
            }
            default_cache()?.clear()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_uses_file_identity_stamp_and_algorithm_version() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        std::fs::write(&source, b"original").unwrap();
        let cache = Cache::open(&dir.path().join("cache.sqlite")).unwrap();
        let record = crate::exact::snapshot(&source).unwrap();
        cache.put(&record, "dhash", 1, b"cached");
        assert_eq!(cache.get(&record, "dhash", 1), Some(b"cached".to_vec()));
        assert!(cache.get(&record, "dhash", 2).is_none());
        std::fs::write(&source, b"changed-size").unwrap();
        assert!(
            cache
                .get(&crate::exact::snapshot(&source).unwrap(), "dhash", 1)
                .is_none()
        );
        assert!(cache.get(&record, "dhash", 1).is_none());
        cache.clear().unwrap();
        assert!(cache.get(&record, "dhash", 1).is_none());
    }
}
