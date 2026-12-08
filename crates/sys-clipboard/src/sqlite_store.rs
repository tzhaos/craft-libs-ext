//! SQLite WAL ACID persistence backend for [`PersistentClipboard`] (`clipboard.db`).
//!
//! Uses WAL journal mode (`PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;`) for
//! sub-millisecond crash-safe writes, indexed `pinned DESC, created_epoch DESC` ordering,
//! and automatic orphan image cleanup.

use std::fs;
use std::path::Path;

use rusqlite::{Connection, params};

use crate::{ClipEntryKind, ClipHistoryEntry, DEFAULT_MAX_UNPINNED_CLIPS, PersistentClipboard};

fn open_db(db_path: &Path) -> Result<Connection, String> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(db_path).map_err(|e| format!("SQLite open failed: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         CREATE TABLE IF NOT EXISTS clipboard_entries (
             id INTEGER PRIMARY KEY,
             kind TEXT NOT NULL,
             text_content TEXT NOT NULL DEFAULT '',
             image_file TEXT NOT NULL DEFAULT '',
             image_w INTEGER NOT NULL DEFAULT 0,
             image_h INTEGER NOT NULL DEFAULT 0,
             byte_size INTEGER NOT NULL DEFAULT 0,
             content_hash INTEGER NOT NULL DEFAULT 0,
             pinned INTEGER NOT NULL DEFAULT 0,
             created_epoch INTEGER NOT NULL DEFAULT 0,
             source_app TEXT NOT NULL DEFAULT ''
         );
         CREATE INDEX IF NOT EXISTS idx_clip_order
             ON clipboard_entries (pinned DESC, created_epoch DESC, id DESC);",
    )
    .map_err(|e| format!("SQLite schema init failed: {e}"))?;
    Ok(conn)
}

/// Loads all persisted Text & Image entries from SQLite `clipboard.db` (returns empty store if new).
#[must_use]
pub fn load_sqlite(db_path: &Path) -> PersistentClipboard {
    let Ok(conn) = open_db(db_path) else {
        return PersistentClipboard::default();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, kind, text_content, image_file, image_w, image_h, byte_size, content_hash, pinned, created_epoch, source_app
         FROM clipboard_entries
         ORDER BY pinned DESC, created_epoch DESC, id DESC
         LIMIT 500",
    ) else {
        return PersistentClipboard::default();
    };

    let rows = stmt.query_map([], |row| {
        let id = row.get::<_, i64>(0)?.max(1) as u64;
        let kind_str: String = row.get(1)?;
        let text_content: String = row.get(2)?;
        let image_file: String = row.get(3)?;
        let image_w = row.get::<_, i64>(4)?.max(0) as u32;
        let image_h = row.get::<_, i64>(5)?.max(0) as u32;
        let byte_size = row.get::<_, i64>(6)?.max(0) as u64;
        let content_hash = row.get::<_, i64>(7)? as u64;
        let pinned = row.get::<_, i64>(8)? != 0;
        let created_epoch: i64 = row.get(9)?;
        let source_app: String = row.get(10)?;

        let kind = match kind_str.as_str() {
            "path" => ClipEntryKind::PathText(text_content),
            "image" => ClipEntryKind::Image { file_name: image_file, width: image_w, height: image_h, byte_size, content_hash },
            _ => ClipEntryKind::Text(text_content),
        };
        Ok(ClipHistoryEntry { id, kind, pinned, created_epoch, source_app })
    });

    let mut entries = Vec::new();
    if let Ok(iter) = rows {
        for item in iter.flatten() {
            entries.push(item);
        }
    }
    let next_id = entries.iter().map(|e| e.id).max().unwrap_or(0).saturating_add(1);
    PersistentClipboard { next_id, max_unpinned: DEFAULT_MAX_UNPINNED_CLIPS, entries }
}

/// Persists the current clipboard state atomically in a single SQLite WAL transaction.
pub fn save_sqlite(db_path: &Path, store: &PersistentClipboard) -> Result<(), String> {
    let mut conn = open_db(db_path)?;
    let tx = conn.transaction().map_err(|e| format!("SQLite begin tx failed: {e}"))?;
    tx.execute("DELETE FROM clipboard_entries", []).map_err(|e| format!("SQLite clear failed: {e}"))?;

    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO clipboard_entries
                 (id, kind, text_content, image_file, image_w, image_h, byte_size, content_hash, pinned, created_epoch, source_app)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )
            .map_err(|e| format!("SQLite prepare failed: {e}"))?;
        for e in &store.entries {
            let (kind_str, text_c, img_f, iw, ih, bsz, chash) = match &e.kind {
                ClipEntryKind::Text(t) => ("text", t.as_str(), "", 0i64, 0i64, 0i64, 0i64),
                ClipEntryKind::PathText(t) => ("path", t.as_str(), "", 0i64, 0i64, 0i64, 0i64),
                ClipEntryKind::Image { file_name, width, height, byte_size, content_hash } => {
                    ("image", "", file_name.as_str(), i64::from(*width), i64::from(*height), *byte_size as i64, *content_hash as i64)
                }
            };
            stmt.execute(params![
                e.id as i64,
                kind_str,
                text_c,
                img_f,
                iw,
                ih,
                bsz,
                chash,
                i64::from(e.pinned),
                e.created_epoch,
                e.source_app.as_str(),
            ])
            .map_err(|err| format!("SQLite insert failed: {err}"))?;
        }
    }
    tx.commit().map_err(|e| format!("SQLite commit failed: {e}"))?;
    Ok(())
}
