use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};
use std::path::Path;

pub struct CacheDb {
    conn: Connection,
}

pub struct CachedEntry<T> {
    pub value: T,
    pub fetched_at: DateTime<Utc>,
}

fn escape_like_pattern(prefix: &str) -> String {
    let mut escaped = String::with_capacity(prefix.len());
    for c in prefix.chars() {
        match c {
            '\\' => escaped.push_str("\\\\"),
            '%' => escaped.push_str("\\%"),
            '_' => escaped.push_str("\\_"),
            _ => escaped.push(c),
        }
    }
    escaped
}

impl CacheDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(path).map_err(|e| format!("sqlite open failed: {e}"))?;
        conn.execute_batch("PRAGMA busy_timeout = 5000;")
            .map_err(|e| format!("sqlite pragma failed: {e}"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS kv_cache (
                key TEXT PRIMARY KEY,
                payload TEXT NOT NULL,
                fetched_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS aliases (
                provider_norm TEXT PRIMARY KEY,
                stats_id TEXT NOT NULL
            );",
        )
        .map_err(|e| format!("sqlite init failed: {e}"))?;
        Ok(Self { conn })
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<CachedEntry<T>>, String> {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT payload, fetched_at FROM kv_cache WHERE key = ?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;

        match row {
            Some((payload, ts)) => {
                let value = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
                let fetched_at = match DateTime::parse_from_rfc3339(&ts) {
                    Ok(ts) => ts.with_timezone(&Utc),
                    Err(err) => {
                        eprintln!(
                            "warning: invalid fetched_at timestamp {ts:?} in cache: {err}; treating as Unix epoch"
                        );
                        DateTime::<Utc>::UNIX_EPOCH
                    }
                };
                Ok(Some(CachedEntry { value, fetched_at }))
            }
            None => Ok(None),
        }
    }

    pub fn set<T: Serialize>(&self, key: &str, value: &T) -> Result<(), String> {
        let payload = serde_json::to_string(value).map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO kv_cache (key, payload, fetched_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET payload = excluded.payload, fetched_at = excluded.fetched_at",
                params![key, payload, now],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn is_fresh(entry: &CachedEntry<impl Sized>, ttl_hours: u64) -> bool {
        let age = Utc::now().signed_duration_since(entry.fetched_at);
        age.num_seconds() >= 0 && (age.num_seconds() as u64) < ttl_hours.saturating_mul(3600)
    }

    pub fn delete_key(&self, key: &str) -> Result<usize, String> {
        self.conn
            .execute("DELETE FROM kv_cache WHERE key = ?1", params![key])
            .map_err(|e| e.to_string())
    }

    pub fn keys_with_prefix(&self, prefix: &str) -> Result<Vec<String>, String> {
        let pattern = format!("{}%", escape_like_pattern(prefix));
        let mut stmt = self
            .conn
            .prepare("SELECT key FROM kv_cache WHERE key LIKE ?1 ESCAPE '\\'")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([pattern], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut keys = Vec::new();
        for row in rows {
            keys.push(row.map_err(|e| e.to_string())?);
        }
        Ok(keys)
    }

    pub fn load_aliases(&self) -> Result<std::collections::HashMap<String, String>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT provider_norm, stats_id FROM aliases")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        let mut map = std::collections::HashMap::new();
        for row in rows {
            let (k, v) = row.map_err(|e| e.to_string())?;
            map.insert(k, v);
        }
        Ok(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEMP_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn test_is_fresh_respects_ttl() {
        let entry = CachedEntry {
            value: (),
            fetched_at: Utc::now() - Duration::hours(25),
        };
        assert!(!CacheDb::is_fresh(&entry, 24));
        assert!(CacheDb::is_fresh(&entry, 720));
    }

    #[test]
    fn test_get_uses_epoch_for_invalid_rfc3339() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-cache-rfc3339-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let db = CacheDb::open(&dir.join("state.sqlite")).unwrap();
        db.set("index:a", &1).unwrap();
        db.conn
            .execute(
                "UPDATE kv_cache SET fetched_at = ?1 WHERE key = ?2",
                rusqlite::params!["not-a-timestamp", "index:a"],
            )
            .unwrap();

        let entry = db.get::<i32>("index:a").unwrap().unwrap();
        assert_eq!(
            entry.fetched_at,
            chrono::DateTime::<chrono::Utc>::UNIX_EPOCH
        );
        assert!(!CacheDb::is_fresh(&entry, 24));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cache_key_delete_and_prefix() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-cache-test-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let db = CacheDb::open(&dir.join("state.sqlite")).unwrap();
        db.set("index:a", &1).unwrap();
        db.set("index:b", &2).unwrap();
        db.set("catalog:x", &3).unwrap();

        let mut indexes = db.keys_with_prefix("index:").unwrap();
        indexes.sort();
        assert_eq!(indexes, vec!["index:a", "index:b"]);
        assert_eq!(db.delete_key("index:a").unwrap(), 1);
        assert_eq!(db.keys_with_prefix("index:").unwrap(), vec!["index:b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_keys_with_prefix_escapes_like_wildcards() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-like-test-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let db = CacheDb::open(&dir.join("state.sqlite")).unwrap();
        db.set("index:100%_test", &1).unwrap();
        db.set("index:100Xtest", &2).unwrap();
        db.set("index:100%Xtest", &3).unwrap();
        db.set("index:100_Xtest", &4).unwrap();
        db.set("index:a\\b", &5).unwrap();
        db.set("index:axb", &6).unwrap();

        let mut got = db.keys_with_prefix("index:100%_test").unwrap();
        got.sort();
        assert_eq!(got, vec!["index:100%_test"]);

        let mut got = db.keys_with_prefix("index:a\\b").unwrap();
        got.sort();
        assert_eq!(got, vec!["index:a\\b"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_aliases_returns_inserted_rows() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-cache-aliases-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let db = CacheDb::open(&dir.join("state.sqlite")).unwrap();
        db.conn
            .execute(
                "INSERT INTO aliases (provider_norm, stats_id) VALUES (?1, ?2)",
                rusqlite::params!["kilo/test", "stats/test"],
            )
            .unwrap();
        let aliases = db.load_aliases().unwrap();
        assert_eq!(
            aliases.get("kilo/test").map(String::as_str),
            Some("stats/test")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
