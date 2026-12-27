use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use crate::models::{ClipEntry, ClipKind, SearchFilter};

pub struct Storage {
    conn: Connection,
    db_path: PathBuf,
    images_dir: PathBuf,
    max_items: usize,
}

impl Storage {
    pub fn open(db_path: &Path, images_dir: PathBuf, max_items: usize) -> Result<Self, String> {
        let conn = Connection::open(db_path)
            .map_err(|e| format!("Failed to open SQLite database: {e}"))?;

        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS clips (
                id            INTEGER PRIMARY KEY AUTOINCREMENT,
                kind          TEXT    NOT NULL,
                content_text  TEXT,
                ocr_text      TEXT,
                image_path    TEXT,
                image_width   INTEGER,
                image_height  INTEGER,
                source_app    TEXT,
                content_hash  TEXT    NOT NULL UNIQUE,
                pinned        INTEGER NOT NULL DEFAULT 0,
                created_at    INTEGER NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS clips_fts USING fts5(
                content_text,
                ocr_text,
                content='clips',
                content_rowid='id',
                tokenize='unicode61'
            );

            CREATE TRIGGER IF NOT EXISTS clips_ai AFTER INSERT ON clips BEGIN
                INSERT INTO clips_fts(rowid, content_text, ocr_text)
                VALUES (new.id, COALESCE(new.content_text, ''), COALESCE(new.ocr_text, ''));
            END;

            CREATE TRIGGER IF NOT EXISTS clips_ad AFTER DELETE ON clips BEGIN
                INSERT INTO clips_fts(clips_fts, rowid, content_text, ocr_text)
                VALUES ('delete', old.id, COALESCE(old.content_text, ''), COALESCE(old.ocr_text, ''));
            END;

            CREATE TRIGGER IF NOT EXISTS clips_au AFTER UPDATE OF content_text, ocr_text ON clips BEGIN
                INSERT INTO clips_fts(clips_fts, rowid, content_text, ocr_text)
                VALUES ('delete', old.id, COALESCE(old.content_text, ''), COALESCE(old.ocr_text, ''));
                INSERT INTO clips_fts(rowid, content_text, ocr_text)
                VALUES (new.id, COALESCE(new.content_text, ''), COALESCE(new.ocr_text, ''));
            END;
            ",
        )
        .map_err(|e| format!("Failed to initialize SQLite schema: {e}"))?;

        Ok(Self {
            conn,
            db_path: db_path.to_path_buf(),
            images_dir,
            max_items,
        })
    }

    pub fn insert_text(
        &self,
        text: &str,
        source_app: Option<&str>,
    ) -> Result<(i64, bool), String> {
        let hash = sha256_hex(text.as_bytes());
        let now = Utc::now().timestamp_millis();

        if let Some(existing_id) = self.find_id_by_hash(&hash)? {
            self.conn
                .execute(
                    "UPDATE clips SET created_at = ?1 WHERE id = ?2",
                    params![now, existing_id],
                )
                .map_err(|e| format!("Failed to bump duplicate text clip: {e}"))?;
            return Ok((existing_id, false));
        }

        self.conn
            .execute(
                "INSERT INTO clips (kind, content_text, source_app, content_hash, pinned, created_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5)",
                params![ClipKind::Text.as_str(), text, source_app, hash, now],
            )
            .map_err(|e| format!("Failed to insert text clip: {e}"))?;

        let id = self.conn.last_insert_rowid();
        let _ = self.prune();
        Ok((id, true))
    }

    pub fn insert_image(
        &self,
        png_bytes: &[u8],
        width: u32,
        height: u32,
        source_app: Option<&str>,
    ) -> Result<(i64, PathBuf, bool), String> {
        let hash = sha256_hex(png_bytes);
        let now = Utc::now().timestamp_millis();

        if let Some(existing_id) = self.find_id_by_hash(&hash)? {
            self.conn
                .execute(
                    "UPDATE clips SET created_at = ?1 WHERE id = ?2",
                    params![now, existing_id],
                )
                .map_err(|e| format!("Failed to bump duplicate image clip: {e}"))?;
            let path = self.images_dir.join(format!("{hash}.png"));
            return Ok((existing_id, path, false));
        }

        let path = self.images_dir.join(format!("{hash}.png"));
        if !path.exists() {
            fs::write(&path, png_bytes)
                .map_err(|e| format!("Failed to write screenshot PNG: {e}"))?;
        }

        self.conn
            .execute(
                "INSERT INTO clips (kind, image_path, image_width, image_height, source_app, content_hash, pinned, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
                params![
                    ClipKind::Image.as_str(),
                    path.to_string_lossy().to_string(),
                    width as i64,
                    height as i64,
                    source_app,
                    hash,
                    now
                ],
            )
            .map_err(|e| format!("Failed to insert image clip: {e}"))?;

        let id = self.conn.last_insert_rowid();
        let _ = self.prune();
        Ok((id, path, true))
    }

    pub fn update_ocr_text(&self, id: i64, ocr_text: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE clips SET ocr_text = ?1 WHERE id = ?2",
                params![ocr_text, id],
            )
            .map_err(|e| format!("Failed to update OCR text: {e}"))?;
        Ok(())
    }

    pub fn toggle_pin(&self, id: i64) -> Result<bool, String> {
        self.conn
            .execute(
                "UPDATE clips SET pinned = CASE WHEN pinned = 0 THEN 1 ELSE 0 END WHERE id = ?1",
                params![id],
            )
            .map_err(|e| format!("Failed to toggle pin: {e}"))?;
        let pinned: i64 = self
            .conn
            .query_row("SELECT pinned FROM clips WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .map_err(|e| format!("Failed to read pin state: {e}"))?;
        Ok(pinned != 0)
    }

    pub fn delete(&self, id: i64) -> Result<(), String> {
        let img_path: Option<String> = self
            .conn
            .query_row(
                "SELECT image_path FROM clips WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("Failed to look up clip before delete: {e}"))?
            .flatten();

        if let Err(e) = self
            .conn
            .execute("DELETE FROM clips WHERE id = ?1", params![id])
        {
            if e.to_string().contains("malformed") {
                self.rebuild_fts()?;
                self.conn
                    .execute("DELETE FROM clips WHERE id = ?1", params![id])
                    .map_err(|e2| format!("Failed to delete clip: {e2}"))?;
            } else {
                return Err(format!("Failed to delete clip: {e}"));
            }
        }

        if let Some(p) = img_path {
            let _ = fs::remove_file(p);
        }
        Ok(())
    }

    pub fn rebuild_fts(&self) -> Result<(), String> {
        self.conn
            .execute("INSERT INTO clips_fts(clips_fts) VALUES('rebuild')", [])
            .map_err(|e| format!("Failed to rebuild FTS5 index: {e}"))?;
        Ok(())
    }

    pub fn clear_unpinned(&self) -> Result<usize, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT image_path FROM clips WHERE pinned = 0 AND image_path IS NOT NULL")
            .map_err(|e| format!("Failed to query unpinned images: {e}"))?;
        let paths: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .map_err(|e| format!("Failed to read unpinned image paths: {e}"))?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);

        let deleted = match self
            .conn
            .execute("DELETE FROM clips WHERE pinned = 0", [])
        {
            Ok(n) => n,
            Err(e) if e.to_string().contains("malformed") => {
                self.rebuild_fts()?;
                self.conn
                    .execute("DELETE FROM clips WHERE pinned = 0", [])
                    .map_err(|e2| format!("Failed to clear unpinned clips: {e2}"))?
            }
            Err(e) => return Err(format!("Failed to clear unpinned clips: {e}")),
        };

        for p in paths {
            let _ = fs::remove_file(p);
        }
        Ok(deleted)
    }

    /// Delete unpinned items created at or after `cutoff_ms` (e.g. last 1h / 24h / 7d).
    pub fn clear_since_ms(&self, cutoff_ms: i64) -> Result<usize, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT image_path FROM clips
                 WHERE pinned = 0 AND created_at >= ?1 AND image_path IS NOT NULL",
            )
            .map_err(|e| format!("Failed to query recent images: {e}"))?;
        let paths: Vec<String> = stmt
            .query_map(params![cutoff_ms], |r| r.get(0))
            .map_err(|e| format!("Failed to read recent image paths: {e}"))?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);

        let deleted = match self.conn.execute(
            "DELETE FROM clips WHERE pinned = 0 AND created_at >= ?1",
            params![cutoff_ms],
        ) {
            Ok(n) => n,
            Err(e) if e.to_string().contains("malformed") => {
                self.rebuild_fts()?;
                self.conn
                    .execute(
                        "DELETE FROM clips WHERE pinned = 0 AND created_at >= ?1",
                        params![cutoff_ms],
                    )
                    .map_err(|e2| format!("Failed to clear recent clips: {e2}"))?
            }
            Err(e) => return Err(format!("Failed to clear recent clips: {e}")),
        };

        for p in paths {
            let _ = fs::remove_file(p);
        }
        Ok(deleted)
    }

    /// Automatically remove unpinned items older than `days` days.
    pub fn prune_older_than_days(&self, days: u32) -> Result<usize, String> {
        let cutoff_ms = Utc::now().timestamp_millis() - (days as i64) * 86_400_000;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT image_path FROM clips
                 WHERE pinned = 0 AND created_at < ?1 AND image_path IS NOT NULL",
            )
            .map_err(|e| format!("Failed to query expired images: {e}"))?;
        let paths: Vec<String> = stmt
            .query_map(params![cutoff_ms], |r| r.get(0))
            .map_err(|e| format!("Failed to read expired image paths: {e}"))?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);

        let deleted = match self.conn.execute(
            "DELETE FROM clips WHERE pinned = 0 AND created_at < ?1",
            params![cutoff_ms],
        ) {
            Ok(n) => n,
            Err(e) if e.to_string().contains("malformed") => {
                self.rebuild_fts()?;
                self.conn
                    .execute(
                        "DELETE FROM clips WHERE pinned = 0 AND created_at < ?1",
                        params![cutoff_ms],
                    )
                    .map_err(|e2| format!("Failed to prune expired clips: {e2}"))?
            }
            Err(e) => return Err(format!("Failed to prune expired clips: {e}")),
        };

        for p in paths {
            let _ = fs::remove_file(p);
        }
        Ok(deleted)
    }

    /// Approximate total local storage used by AmberClip (SQLite DB + PNG screenshots).
    pub fn disk_usage_bytes(&self) -> u64 {
        let mut total = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        if let Ok(entries) = fs::read_dir(&self.images_dir) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        total += meta.len();
                    }
                }
            }
        }
        total
    }

    pub fn search(
        &self,
        query: &str,
        filter: SearchFilter,
        limit: usize,
    ) -> Result<Vec<ClipEntry>, String> {
        let trimmed = query.trim();
        let kind_clause = match filter {
            SearchFilter::All => "",
            SearchFilter::Text => "AND c.kind = 'text'",
            SearchFilter::Images => "AND c.kind = 'image'",
            SearchFilter::Pinned => "AND c.pinned = 1",
        };

        if trimmed.is_empty() {
            let sql = format!(
                "SELECT c.id, c.kind, c.content_text, c.ocr_text, c.image_path,
                        c.image_width, c.image_height, c.source_app, c.content_hash,
                        c.pinned, c.created_at
                 FROM clips c
                 WHERE 1=1 {kind_clause}
                 ORDER BY c.pinned DESC, c.created_at DESC
                 LIMIT ?1"
            );
            let mut stmt = self
                .conn
                .prepare(&sql)
                .map_err(|e| format!("Failed to prepare list query: {e}"))?;
            let rows = stmt
                .query_map(params![limit as i64], map_row)
                .map_err(|e| format!("Failed to execute list query: {e}"))?;
            return Ok(rows.filter_map(Result::ok).collect());
        }

        // FTS5 prefix search across tokens so typing feels instantaneous
        let fts_query = build_fts_query(trimmed);
        if !fts_query.is_empty() {
            let sql = format!(
                "SELECT c.id, c.kind, c.content_text, c.ocr_text, c.image_path,
                        c.image_width, c.image_height, c.source_app, c.content_hash,
                        c.pinned, c.created_at
                 FROM clips_fts f
                 JOIN clips c ON c.id = f.rowid
                 WHERE clips_fts MATCH ?1 {kind_clause}
                 ORDER BY c.pinned DESC, rank, c.created_at DESC
                 LIMIT ?2"
            );
            if let Ok(mut stmt) = self.conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params![fts_query, limit as i64], map_row) {
                    let results: Vec<ClipEntry> = rows.filter_map(Result::ok).collect();
                    if !results.is_empty() {
                        return Ok(results);
                    }
                }
            }
        }

        // Fallback substring LIKE search (helps for partial symbols, URLs, hex codes)
        let like_pattern = format!("%{trimmed}%");
        let sql = format!(
            "SELECT c.id, c.kind, c.content_text, c.ocr_text, c.image_path,
                    c.image_width, c.image_height, c.source_app, c.content_hash,
                    c.pinned, c.created_at
             FROM clips c
             WHERE (COALESCE(c.content_text, '') LIKE ?1 OR COALESCE(c.ocr_text, '') LIKE ?1)
                   {kind_clause}
             ORDER BY c.pinned DESC, c.created_at DESC
             LIMIT ?2"
        );
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| format!("Failed to prepare fallback search: {e}"))?;
        let rows = stmt
            .query_map(params![like_pattern, limit as i64], map_row)
            .map_err(|e| format!("Failed to execute fallback search: {e}"))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn total_count(&self) -> usize {
        self.conn
            .query_row("SELECT COUNT(*) FROM clips", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as usize
    }

    fn find_id_by_hash(&self, hash: &str) -> Result<Option<i64>, String> {
        self.conn
            .query_row(
                "SELECT id FROM clips WHERE content_hash = ?1",
                params![hash],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("Failed to check duplicate hash: {e}"))
    }

    fn prune(&self) -> Result<(), String> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM clips WHERE pinned = 0", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        let max = self.max_items as i64;
        if count <= max {
            return Ok(());
        }

        let excess = count - max;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, image_path FROM clips
                 WHERE pinned = 0
                 ORDER BY created_at ASC
                 LIMIT ?1",
            )
            .map_err(|e| format!("Failed to prepare prune query: {e}"))?;
        let victims: Vec<(i64, Option<String>)> = stmt
            .query_map(params![excess], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| format!("Failed to query prune victims: {e}"))?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);

        for (id, img_path) in victims {
            let _ = self
                .conn
                .execute("DELETE FROM clips WHERE id = ?1", params![id]);
            if let Some(p) = img_path {
                let _ = fs::remove_file(p);
            }
        }
        Ok(())
    }
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipEntry> {
    let kind_str: String = row.get(1)?;
    let image_path_str: Option<String> = row.get(4)?;
    let pinned_int: i64 = row.get(9)?;
    Ok(ClipEntry {
        id: row.get(0)?,
        kind: ClipKind::from_db(&kind_str),
        content_text: row.get(2)?,
        ocr_text: row.get(3)?,
        image_path: image_path_str.map(PathBuf::from),
        image_width: row.get::<_, Option<i64>>(5)?.map(|v| v as u32),
        image_height: row.get::<_, Option<i64>>(6)?.map(|v| v as u32),
        source_app: row.get(7)?,
        content_hash: row.get(8)?,
        pinned: pinned_int != 0,
        created_at: row.get(10)?,
    })
}

fn build_fts_query(raw: &str) -> String {
    raw.split_whitespace()
        .map(|tok| {
            let cleaned: String = tok
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if cleaned.is_empty() {
                String::new()
            } else {
                format!("\"{cleaned}\"*")
            }
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}
