//! SQLite 3 (WAL mode) persistent NAS / remote file service vault (`network_vault.db`).
//!
//! Stores connection profiles, aliases, login history, failure diagnostics, and Windows DPAPI
//! encrypted password blobs (never plaintext).

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, params};

use crate::{NetConnStatus, NetProtocol, SavedNetConnection, UpsertNetConnection, extract_unc_host, protect_secret};

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

fn open_db(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).map_err(|e| format!("Failed to open network vault DB: {e}"))?;
    let _ = conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 3000;
         CREATE TABLE IF NOT EXISTS net_connections (
             id                  INTEGER PRIMARY KEY AUTOINCREMENT,
             alias               TEXT NOT NULL DEFAULT '',
             protocol            TEXT NOT NULL DEFAULT 'smb',
             unc_path            TEXT NOT NULL UNIQUE,
             display_url         TEXT NOT NULL DEFAULT '',
             host                TEXT NOT NULL DEFAULT '',
             username            TEXT NOT NULL DEFAULT '',
             encrypted_password  BLOB NOT NULL DEFAULT X'',
             has_password        INTEGER NOT NULL DEFAULT 0,
             drive_letter        TEXT,
             pinned              INTEGER NOT NULL DEFAULT 0,
             last_connected_unix INTEGER NOT NULL DEFAULT 0,
             last_status         TEXT NOT NULL DEFAULT 'unknown',
             last_error          TEXT NOT NULL DEFAULT '',
             connect_count       INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_net_conn_order
             ON net_connections(pinned DESC, last_connected_unix DESC, id DESC);",
    );
    Ok(conn)
}

/// In-memory view synchronized with the ACID SQLite WAL `network_vault.db`.
#[derive(Clone, Debug, Default)]
pub struct NetworkVault {
    pub connections: Vec<SavedNetConnection>,
    db_path: Option<std::path::PathBuf>,
}

impl NetworkVault {
    /// Creates an ephemeral in-memory vault (for isolated tests).
    #[must_use]
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Opens or initializes `network_vault.db` and loads all saved remote connections.
    #[must_use]
    pub fn load_from_path(path: &Path) -> Self {
        let mut vault = Self { connections: Vec::new(), db_path: Some(path.to_path_buf()) };
        if let Ok(conn) = open_db(path) {
            vault.connections = query_all(&conn);
        }
        vault
    }

    /// Finds the best matching saved credential for a UNC path:
    /// exact share match first, then same-host fallback.
    #[must_use]
    pub fn find_for_unc(&self, unc_path: &str) -> Option<&SavedNetConnection> {
        let norm = unc_path.trim_end_matches(['\\', '/']);
        if let Some(exact) = self.connections.iter().find(|c| {
            let saved = c.unc_path.trim_end_matches(['\\', '/']);
            saved.eq_ignore_ascii_case(norm) || norm.to_ascii_lowercase().starts_with(&format!("{}\\", saved.to_ascii_lowercase()))
        }) {
            return Some(exact);
        }
        let host = extract_unc_host(norm)?;
        self.connections.iter().find(|c| c.host.eq_ignore_ascii_case(&host))
    }

    #[must_use]
    pub fn find_by_id(&self, id: i64) -> Option<&SavedNetConnection> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// Inserts or updates a remote connection (encrypting any provided plaintext password with DPAPI).
    pub fn upsert(&mut self, req: UpsertNetConnection) -> Result<i64, String> {
        let existing = req
            .id
            .and_then(|id| self.connections.iter().find(|c| c.id == id))
            .or_else(|| self.connections.iter().find(|c| c.unc_path.eq_ignore_ascii_case(&req.unc_path)))
            .cloned();

        let (encrypted_password, has_password) = match &req.password_plain {
            Some(plain) if !plain.is_empty() => (protect_secret(plain)?, true),
            Some(_) => (Vec::new(), false),
            None => existing.as_ref().map_or((Vec::new(), false), |e| (e.encrypted_password.clone(), e.has_password)),
        };

        let now = unix_now();
        let last_connected = if req.bump_connected { now } else { existing.as_ref().map_or(now, |e| e.last_connected_unix) };
        let connect_count = existing.as_ref().map_or(0, |e| e.connect_count) + i64::from(req.bump_connected);

        let drive_clean = req.drive_letter.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);

        if let Some(path) = &self.db_path {
            let conn = open_db(path)?;
            let id = if let Some(prev) = &existing {
                conn.execute(
                    "UPDATE net_connections
                     SET alias = ?1, protocol = ?2, unc_path = ?3, display_url = ?4,
                         host = ?5, username = ?6, encrypted_password = ?7, has_password = ?8,
                         drive_letter = ?9, pinned = ?10, last_connected_unix = ?11,
                         last_status = ?12, last_error = ?13, connect_count = ?14
                     WHERE id = ?15",
                    params![
                        req.alias,
                        req.protocol.as_db_str(),
                        req.unc_path,
                        req.display_url,
                        req.host,
                        req.username,
                        encrypted_password,
                        i64::from(has_password),
                        drive_clean,
                        i64::from(req.pinned),
                        last_connected,
                        req.last_status.as_db_str(),
                        req.last_error,
                        connect_count,
                        prev.id,
                    ],
                )
                .map_err(|e| format!("Failed to update connection: {e}"))?;
                prev.id
            } else {
                conn.execute(
                    "INSERT INTO net_connections (
                         alias, protocol, unc_path, display_url, host, username,
                         encrypted_password, has_password, drive_letter, pinned,
                         last_connected_unix, last_status, last_error, connect_count
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                    params![
                        req.alias,
                        req.protocol.as_db_str(),
                        req.unc_path,
                        req.display_url,
                        req.host,
                        req.username,
                        encrypted_password,
                        i64::from(has_password),
                        drive_clean,
                        i64::from(req.pinned),
                        last_connected,
                        req.last_status.as_db_str(),
                        req.last_error,
                        connect_count,
                    ],
                )
                .map_err(|e| format!("Failed to insert connection: {e}"))?;
                conn.last_insert_rowid()
            };
            self.connections = query_all(&conn);
            return Ok(id);
        }

        // In-memory fallback (isolated tests)
        let id = existing.as_ref().map_or_else(|| self.connections.iter().map(|c| c.id).max().unwrap_or(0) + 1, |e| e.id);
        let rec = SavedNetConnection {
            id,
            alias: req.alias,
            protocol: req.protocol,
            unc_path: req.unc_path,
            display_url: req.display_url,
            host: req.host,
            username: req.username,
            encrypted_password,
            has_password,
            drive_letter: drive_clean,
            pinned: req.pinned,
            last_connected_unix: last_connected,
            last_status: req.last_status,
            last_error: req.last_error,
            connect_count,
        };
        if let Some(slot) = self.connections.iter_mut().find(|c| c.id == id) {
            *slot = rec;
        } else {
            self.connections.push(rec);
        }
        self.sort_in_memory();
        Ok(id)
    }

    pub fn update_status(&mut self, unc_path: &str, status: NetConnStatus, error: &str) {
        let Some(rec) = self.connections.iter_mut().find(|c| c.unc_path.eq_ignore_ascii_case(unc_path)) else {
            return;
        };
        rec.last_status = status;
        rec.last_error = error.to_owned();
        if status == NetConnStatus::Connected {
            rec.last_connected_unix = unix_now();
            rec.connect_count += 1;
        }
        let id = rec.id;
        let ts = rec.last_connected_unix;
        let cnt = rec.connect_count;
        if let Some(path) = &self.db_path
            && let Ok(conn) = open_db(path)
        {
            let _ = conn.execute(
                "UPDATE net_connections
                 SET last_status = ?1, last_error = ?2, last_connected_unix = ?3, connect_count = ?4
                 WHERE id = ?5",
                params![status.as_db_str(), error, ts, cnt, id],
            );
        }
        self.sort_in_memory();
    }

    pub fn toggle_pin(&mut self, id: i64) {
        if let Some(rec) = self.connections.iter_mut().find(|c| c.id == id) {
            rec.pinned = !rec.pinned;
            let pinned = rec.pinned;
            if let Some(path) = &self.db_path
                && let Ok(conn) = open_db(path)
            {
                let _ = conn.execute("UPDATE net_connections SET pinned = ?1 WHERE id = ?2", params![i64::from(pinned), id]);
            }
            self.sort_in_memory();
        }
    }

    pub fn remove(&mut self, id: i64) {
        self.connections.retain(|c| c.id != id);
        if let Some(path) = &self.db_path
            && let Ok(conn) = open_db(path)
        {
            let _ = conn.execute("DELETE FROM net_connections WHERE id = ?1", params![id]);
        }
    }

    fn sort_in_memory(&mut self) {
        self.connections
            .sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.last_connected_unix.cmp(&a.last_connected_unix)).then_with(|| b.id.cmp(&a.id)));
    }
}

fn query_all(conn: &Connection) -> Vec<SavedNetConnection> {
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, alias, protocol, unc_path, display_url, host, username,
                encrypted_password, has_password, drive_letter, pinned,
                last_connected_unix, last_status, last_error, connect_count
         FROM net_connections
         ORDER BY pinned DESC, last_connected_unix DESC, id DESC",
    ) else {
        return out;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        let proto_s: String = r.get(2)?;
        let status_s: String = r.get(12)?;
        Ok(SavedNetConnection {
            id: r.get(0)?,
            alias: r.get(1)?,
            protocol: NetProtocol::from_db_str(&proto_s),
            unc_path: r.get(3)?,
            display_url: r.get(4)?,
            host: r.get(5)?,
            username: r.get(6)?,
            encrypted_password: r.get(7)?,
            has_password: r.get::<_, i64>(8)? != 0,
            drive_letter: r.get(9)?,
            pinned: r.get::<_, i64>(10)? != 0,
            last_connected_unix: r.get(11)?,
            last_status: NetConnStatus::from_db_str(&status_s),
            last_error: r.get(13)?,
            connect_count: r.get(14)?,
        })
    }) else {
        return out;
    };
    for row in rows.flatten() {
        out.push(row);
    }
    out
}
