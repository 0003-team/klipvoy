use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use crate::crypto::Vault;
use crate::models::{ClipEntry, ClipKind, SearchFilter};

pub struct Storage {
    conn: Connection,
    db_path: PathBuf,
    images_dir: PathBuf,
    max_items: usize,
    vault: Vault,
}

impl Storage {
    pub fn open(
        db_path: &Path,
        images_dir: PathBuf,
        max_items: usize,
        vault: Vault,
    ) -> Result<Self, String> {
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

            -- Drop legacy plaintext FTS5 index so decrypted text never sits on disk.
            DROP TRIGGER IF EXISTS clips_ai;
            DROP TRIGGER IF EXISTS clips_ad;
            DROP TRIGGER IF EXISTS clips_au;
            DROP TABLE IF EXISTS clips_fts;
            ",
        )
        .map_err(|e| format!("Failed to initialize SQLite schema: {e}"))?;

        Ok(Self {
            conn,
            db_path: db_path.to_path_buf(),
            images_dir,
            max_items,
            vault,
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

        let encrypted = self.vault.encrypt_text(text)?;
        self.conn
            .execute(
                "INSERT INTO clips (kind, content_text, source_app, content_hash, pinned, created_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5)",
                params![ClipKind::Text.as_str(), encrypted, source_app, hash, now],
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
        let path = self.images_dir.join(format!("{hash}.enc"));

        if let Some(existing_id) = self.find_id_by_hash(&hash)? {
            self.conn
                .execute(
                    "UPDATE clips SET created_at = ?1 WHERE id = ?2",
                    params![now, existing_id],
                )
                .map_err(|e| format!("Failed to bump duplicate image clip: {e}"))?;
            return Ok((existing_id, path, false));
        }

        if !path.exists() {
            let encrypted = self.vault.encrypt_bytes(png_bytes)?;
            fs::write(&path, encrypted)
                .map_err(|e| format!("Failed to write encrypted screenshot: {e}"))?;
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
        let encrypted = self.vault.encrypt_text(ocr_text)?;
        self.conn
            .execute(
                "UPDATE clips SET ocr_text = ?1 WHERE id = ?2",
                params![encrypted, id],
            )
            .map_err(|e| format!("Failed to update OCR text: {e}"))?;
        Ok(())
    }

    pub fn read_image_bytes(&self, path: &Path) -> Result<Vec<u8>, String> {
        let raw = fs::read(path).map_err(|e| format!("Failed to read image file: {e}"))?;
        self.vault.decrypt_bytes(&raw)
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

        self.conn
            .execute("DELETE FROM clips WHERE id = ?1", params![id])
            .map_err(|e| format!("Failed to delete clip: {e}"))?;

        if let Some(p) = img_path {
            let _ = fs::remove_file(p);
        }
        Ok(())
    }

    pub fn clear_unpinned(&self) -> Result<(), String> {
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

        self.conn
            .execute("DELETE FROM clips WHERE pinned = 0", [])
            .map_err(|e| format!("Failed to clear unpinned clips: {e}"))?;

        for p in paths {
            let _ = fs::remove_file(p);
        }
        Ok(())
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

        let deleted = self
            .conn
            .execute(
                "DELETE FROM clips WHERE pinned = 0 AND created_at >= ?1",
                params![cutoff_ms],
            )
            .map_err(|e| format!("Failed to clear recent clips: {e}"))?;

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

        let deleted = self
            .conn
            .execute(
                "DELETE FROM clips WHERE pinned = 0 AND created_at < ?1",
                params![cutoff_ms],
            )
            .map_err(|e| format!("Failed to prune expired clips: {e}"))?;

        for p in paths {
            let _ = fs::remove_file(p);
        }
        Ok(deleted)
    }

    /// Approximate total local storage used by Klipvoy (SQLite DB + encrypted screenshots).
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

    /// Decrypts items in RAM so plaintext never touches disk inside an FTS table.
    pub fn search(
        &self,
        query: &str,
        filter: SearchFilter,
        limit: usize,
    ) -> Result<Vec<ClipEntry>, String> {
        let trimmed = query.trim().to_lowercase();
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();

        let kind_clause = match filter {
            SearchFilter::All => "",
            SearchFilter::Text => "WHERE kind = 'text'",
            SearchFilter::Images => "WHERE kind = 'image'",
            SearchFilter::Pinned => "WHERE pinned = 1",
        };

        // Fetch capped rows when query is empty; scan all when searching encrypted contents
        let sql = if tokens.is_empty() {
            format!(
                "SELECT id, kind, content_text, ocr_text, image_path,
                        image_width, image_height, source_app, content_hash,
                        pinned, created_at
                 FROM clips
                 {kind_clause}
                 ORDER BY pinned DESC, created_at DESC
                 LIMIT {limit}"
            )
        } else {
            format!(
                "SELECT id, kind, content_text, ocr_text, image_path,
                        image_width, image_height, source_app, content_hash,
                        pinned, created_at
                 FROM clips
                 {kind_clause}
                 ORDER BY pinned DESC, created_at DESC"
            )
        };

        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| format!("Failed to prepare search query: {e}"))?;

        let rows = stmt
            .query_map([], map_row)
            .map_err(|e| format!("Failed to execute search query: {e}"))?;

        let mut out = Vec::new();
        for mut entry in rows.filter_map(Result::ok) {
            if let Some(enc) = entry.content_text.take() {
                entry.content_text = Some(self.vault.decrypt_text(&enc));
            }
            if let Some(enc) = entry.ocr_text.take() {
                entry.ocr_text = Some(self.vault.decrypt_text(&enc));
            }

            if !tokens.is_empty() {
                let text_l = entry
                    .content_text
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase();
                let ocr_l = entry.ocr_text.as_deref().unwrap_or("").to_lowercase();
                let app_l = entry.source_app.as_deref().unwrap_or("").to_lowercase();
                let matched = tokens
                    .iter()
                    .all(|tok| text_l.contains(tok) || ocr_l.contains(tok) || app_l.contains(tok));
                if !matched {
                    continue;
                }
            }

            out.push(entry);
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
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

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}
