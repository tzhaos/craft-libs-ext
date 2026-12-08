//! Windows SMB / WebDAV remote share authentication, stale-session cleanup (Error 1219 cure),
//! Windows DPAPI password encryption, and SQLite WAL connection vault (`network_vault.db`).
//!
//! All Win32 FFI (`WNetAddConnection2W`, `WNetCancelConnection2W`, `WNetOpenEnumW`,
//! `CryptProtectData`, `CryptUnprotectData`) is strictly isolated in `windows_impl.rs` so
//! downstream UI/business crates remain `#![forbid(unsafe_code)]`.

mod vault;
#[cfg(windows)]
mod windows_impl;

use std::path::Path;

use serde::{Deserialize, Serialize};

pub use vault::NetworkVault;

/// Remote file service protocol supported natively through Windows WNet / WebClient.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetProtocol {
    #[default]
    Smb,
    WebDav,
}

impl NetProtocol {
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Smb => "SMB",
            Self::WebDav => "WebDAV",
        }
    }

    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Smb => "smb",
            Self::WebDav => "webdav",
        }
    }

    #[must_use]
    pub fn from_db_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("webdav") { Self::WebDav } else { Self::Smb }
    }
}

/// Last known authentication/reachability status of a saved remote connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetConnStatus {
    #[default]
    Unknown,
    Connected,
    AuthFailed,
    Unreachable,
}

impl NetConnStatus {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Connected => "connected",
            Self::AuthFailed => "auth_failed",
            Self::Unreachable => "unreachable",
        }
    }

    #[must_use]
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "connected" => Self::Connected,
            "auth_failed" => Self::AuthFailed,
            "unreachable" => Self::Unreachable,
            _ => Self::Unknown,
        }
    }
}

/// Normalized representation of a user-entered remote NAS / WebDAV address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedRemote {
    pub protocol: NetProtocol,
    /// Hostname or IP address (e.g. `192.168.1.10`, `nas.local`).
    pub host: String,
    /// Windows UNC path usable directly with `fs::read_dir` and `WNetAddConnection2W`
    /// (e.g. `\\192.168.1.10\Builds` or `\\nas.local@SSL@5006\DavWWWRoot\dav`).
    pub unc_path: String,
    /// Share root passed to `WNetAddConnection2W` (e.g. `\\192.168.1.10\Builds`).
    pub share_root: String,
    /// Friendly display URL (keeps `https://...` for WebDAV, or UNC for SMB).
    pub display_url: String,
    /// Suggested friendly alias if user leaves the alias box blank.
    pub suggested_alias: String,
}

/// A saved NAS / remote file service record stored in SQLite (`network_vault.db`).
/// Passwords are encrypted at rest via Windows DPAPI (`CryptProtectData`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedNetConnection {
    pub id: i64,
    pub alias: String,
    pub protocol: NetProtocol,
    pub unc_path: String,
    pub display_url: String,
    pub host: String,
    pub username: String,
    pub encrypted_password: Vec<u8>,
    pub has_password: bool,
    pub drive_letter: Option<String>,
    pub pinned: bool,
    pub last_connected_unix: i64,
    pub last_status: NetConnStatus,
    pub last_error: String,
    pub connect_count: i64,
}

impl SavedNetConnection {
    /// Decrypts the DPAPI-protected password on demand in memory.
    #[must_use]
    pub fn decrypt_password(&self) -> Option<String> {
        if self.encrypted_password.is_empty() {
            return None;
        }
        unprotect_secret(&self.encrypted_password).ok()
    }
}

/// Parameters for creating or updating a saved connection in [`NetworkVault`].
#[derive(Clone, Debug)]
pub struct UpsertNetConnection {
    pub id: Option<i64>,
    pub alias: String,
    pub protocol: NetProtocol,
    pub unc_path: String,
    pub display_url: String,
    pub host: String,
    pub username: String,
    /// `Some(pw)` replaces the stored password (empty string clears it);
    /// `None` preserves any previously stored encrypted password.
    pub password_plain: Option<String>,
    pub drive_letter: Option<String>,
    pub pinned: bool,
    pub last_status: NetConnStatus,
    pub last_error: String,
    pub bump_connected: bool,
}

/// Live OS-reported status of an existing SMB / WebDAV / mapped-drive session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetSessionStatus {
    #[default]
    Connected,
    Disconnected,
    SessionLost,
    NetworkError,
    Paused,
    Remembered,
}

/// A live or remembered network session reported by the Windows OS
/// (`NetUseEnum(level=2)` + `WNetOpenEnumW(RESOURCE_CONNECTED | RESOURCE_REMEMBERED)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveNetSession {
    pub remote_path: String,
    pub local_drive: Option<String>,
    pub host: String,
    pub provider: String,
    pub username: Option<String>,
    pub status: NetSessionStatus,
    pub is_ipc: bool,
}

impl ActiveNetSession {
    /// Stable unique selection key for UI rows and management actions.
    #[must_use]
    pub fn selection_key(&self) -> String {
        match &self.local_drive {
            Some(drv) if !drv.is_empty() => format!("{drv}|{}", self.remote_path),
            _ => self.remote_path.clone(),
        }
    }
}

/// Parameters for [`connect_remote_share`].
#[derive(Clone, Debug)]
pub struct NetConnectRequest {
    pub target_unc: String,
    pub username: String,
    pub password: String,
    pub drive_letter: Option<String>,
    pub persistent: bool,
    /// When true, proactively cancels conflicting/stale OS sessions to the same host
    /// before authenticating (cures Windows Error 1219 and stuck wrong-password loops).
    pub reset_host_sessions: bool,
}

/// Structured outcome of [`connect_remote_share`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetConnectSuccess {
    pub target_unc: String,
    pub cleared_stale_sessions: usize,
}

/// Categorized network connection failure so UI can present exact recovery guidance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetErrorKind {
    WrongCredentials,
    SessionConflict,
    HostUnreachable,
    ShareNotFound,
    PermissionDenied,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetConnectError {
    pub kind: NetErrorKind,
    pub os_code: u32,
    pub message_en: String,
    pub message_zh: String,
}

impl NetConnectError {
    #[must_use]
    pub fn from_win32_code(code: u32, target: &str) -> Self {
        match code {
            1326 | 86 | 1330 | 1331 | 1909 => Self {
                kind: NetErrorKind::WrongCredentials,
                os_code: code,
                message_en: format!("Invalid username or password (error {code})."),
                message_zh: format!("用户名或密码错误（错误码 {code}），请检查后重新输入。"),
            },
            1219 => Self {
                kind: NetErrorKind::SessionConflict,
                os_code: code,
                message_en: "Multiple credentials to the same server (error 1219). Clear existing host sessions and retry.".to_owned(),
                message_zh: "同主机已存在其他账号会话冲突（错误码 1219），请清理旧会话后重试。".to_owned(),
            },
            5 | 65 | 1244 | 1312 | 1385 => Self {
                kind: NetErrorKind::PermissionDenied,
                os_code: code,
                message_en: format!("Authentication required or access denied (error {code})."),
                message_zh: format!("需要登录凭据或权限不足（错误码 {code}）。"),
            },
            53 | 51 | 1203 | 1222 | 1231 => Self {
                kind: NetErrorKind::HostUnreachable,
                os_code: code,
                message_en: format!("Cannot reach {target} (error {code}). Check network/VPN/SMB service."),
                message_zh: format!("无法连接到 {target}（错误码 {code}），请检查网络、VPN 或 NAS 服务。"),
            },
            67 | 55 => Self {
                kind: NetErrorKind::ShareNotFound,
                os_code: code,
                message_en: format!("Network share not found at {target} (error {code})."),
                message_zh: format!("找不到共享目录 {target}（错误码 {code}），请核对共享名。"),
            },
            _ => Self {
                kind: NetErrorKind::Other,
                os_code: code,
                message_en: format!("Connection failed for {target} (Windows error {code})."),
                message_zh: format!("连接 {target} 失败（Windows 错误码 {code}）。"),
            },
        }
    }
}

/// Normalizes SMB (`\\ip\share`, `smb://ip/share`, `ip/share`) or WebDAV (`https://host:port/path`)
/// input into a Windows UNC path + extracted host and share root.
#[must_use]
pub fn normalize_remote_target(raw: &str) -> Option<NormalizedRemote> {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'').trim();
    if trimmed.is_empty() {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return normalize_webdav_url(trimmed);
    }

    let stripped = if lower.starts_with("smb://") {
        &trimmed[6..]
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\UNC\") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix(r"\\") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("//") {
        rest
    } else {
        // Require explicit host/share or IP-like prefix when bare
        if !(trimmed.contains('/') || trimmed.contains('\\')) {
            return None;
        }
        trimmed
    };

    let parts: Vec<&str> = stripped.split(['\\', '/']).filter(|seg| !seg.is_empty()).collect();
    let host = (*parts.first()?).to_owned();
    if host.is_empty() || host.contains(':') && !host.starts_with('[') {
        // Avoid misidentifying local drive paths like `C:\Users`
        if host.len() == 2 && host.as_bytes()[1] == b':' {
            return None;
        }
    }

    let unc_path = format!(r"\\{}", parts.join(r"\"));
    let share_root = if parts.len() >= 2 { format!(r"\\{}\{}", parts[0], parts[1]) } else { format!(r"\\{}", parts[0]) };
    let suggested_alias = if parts.len() >= 2 { format!("{} / {}", parts[0], parts[1]) } else { parts[0].to_owned() };

    Some(NormalizedRemote { protocol: NetProtocol::Smb, host, unc_path: unc_path.clone(), share_root, display_url: unc_path, suggested_alias })
}

fn normalize_webdav_url(url: &str) -> Option<NormalizedRemote> {
    let is_ssl = url.to_ascii_lowercase().starts_with("https://");
    let rest = if is_ssl { &url[8..] } else { &url[7..] };
    let (authority, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (h, Some(p)),
        _ => (authority, None),
    };
    let mut dav_host = host.to_owned();
    if is_ssl {
        dav_host.push_str("@SSL");
    }
    if let Some(p) = port {
        dav_host.push('@');
        dav_host.push_str(p);
    }

    let tail_segs: Vec<&str> = path_part.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    let share_root = format!(r"\\{dav_host}\DavWWWRoot");
    let unc_path = if tail_segs.is_empty() { share_root.clone() } else { format!(r"{share_root}\{}", tail_segs.join(r"\")) };
    let suggested_alias = if let Some(first) = tail_segs.first() { format!("{host} / {first}") } else { format!("{host} (WebDAV)") };

    Some(NormalizedRemote {
        protocol: NetProtocol::WebDav,
        host: host.to_owned(),
        unc_path,
        share_root,
        display_url: url.to_owned(),
        suggested_alias,
    })
}

/// Extracts the UNC host (`192.168.1.10`) from a Windows UNC path (`\\192.168.1.10\Share\Sub`).
#[must_use]
pub fn extract_unc_host(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\UNC\").or_else(|| path.strip_prefix(r"\\")).or_else(|| path.strip_prefix("//"))?;
    let host = rest.split(['\\', '/']).next()?.trim();
    if host.is_empty() {
        None
    } else {
        // Strip WebDAV `@SSL@5006` suffixes for host matching
        Some(host.split('@').next().unwrap_or(host).to_owned())
    }
}

/// Extracts the UNC share root (`\\host\share`) from a deeper UNC path (`\\host\share\a\b`).
#[must_use]
pub fn extract_unc_share_root(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\UNC\").or_else(|| path.strip_prefix(r"\\")).or_else(|| path.strip_prefix("//"))?;
    let mut parts = rest.split(['\\', '/']).filter(|s| !s.is_empty());
    let host = parts.next()?;
    if let Some(share) = parts.next() { Some(format!(r"\\{host}\{share}")) } else { Some(format!(r"\\{host}")) }
}

/// Extracts Windows `(os error N)` code from an error message formatted by Rust's `std::io::Error`.
#[must_use]
pub fn extract_os_error_code(msg: &str) -> Option<u32> {
    let marker = "(os error ";
    let start = msg.find(marker)? + marker.len();
    let tail = &msg[start..];
    let end = tail.find(')')?;
    tail[..end].trim().parse::<u32>().ok()
}

/// Returns `true` if a directory load error on a UNC path indicates missing/wrong/conflicting
/// network credentials and should immediately trigger the NAS Login Dialog.
#[must_use]
pub fn is_unc_auth_error(path: &Path, err_msg: &str) -> bool {
    let raw = path.to_string_lossy();
    if !(raw.starts_with(r"\\") || raw.starts_with("//")) {
        return false;
    }
    if let Some(code) = extract_os_error_code(err_msg) {
        return matches!(code, 5 | 65 | 86 | 1219 | 1244 | 1312 | 1326 | 1330 | 1331 | 1385 | 1909);
    }
    let low = err_msg.to_ascii_lowercase();
    low.contains("access is denied")
        || low.contains("logon failure")
        || low.contains("password")
        || low.contains("multiple connections")
        || low.contains("拒绝访问")
        || low.contains("用户名或密码")
}

/// Protects a secret string (password) using Windows DPAPI (`CryptProtectData`) bound to
/// the current Windows user account. On non-Windows platforms returns UTF-8 bytes as fallback.
pub fn protect_secret(plaintext: &str) -> Result<Vec<u8>, String> {
    if plaintext.is_empty() {
        return Ok(Vec::new());
    }
    #[cfg(windows)]
    {
        windows_impl::dpapi_protect(plaintext.as_bytes())
    }
    #[cfg(not(windows))]
    {
        Ok(plaintext.as_bytes().to_vec())
    }
}

/// Decrypts a DPAPI-protected secret blob back into a plaintext string in memory.
pub fn unprotect_secret(blob: &[u8]) -> Result<String, String> {
    if blob.is_empty() {
        return Ok(String::new());
    }
    #[cfg(windows)]
    {
        let raw = windows_impl::dpapi_unprotect(blob)?;
        String::from_utf8(raw).map_err(|e| format!("Invalid UTF-8 in secret: {e}"))
    }
    #[cfg(not(windows))]
    {
        String::from_utf8(blob.to_vec()).map_err(|e| format!("Invalid UTF-8 in secret: {e}"))
    }
}

/// Authenticates and connects to a Windows SMB / WebDAV share, automatically purging
/// conflicting or stale Windows sessions (Error 1219 / 1326 recovery).
pub fn connect_remote_share(req: &NetConnectRequest) -> Result<NetConnectSuccess, NetConnectError> {
    #[cfg(windows)]
    {
        windows_impl::connect_remote_share(req)
    }
    #[cfg(not(windows))]
    {
        Ok(NetConnectSuccess { target_unc: req.target_unc.clone(), cleared_stale_sessions: 0 })
    }
}

/// Disconnects a specific Windows network share or mapped drive (`WNetCancelConnection2W`).
pub fn disconnect_remote_share(target: &str, force: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::disconnect_remote_share(target, force)
    }
    #[cfg(not(windows))]
    {
        let _ = (target, force);
        Ok(())
    }
}

/// Cancels ALL active Windows SMB/WebDAV sessions targeting `host` (including `IPC$` and mapped drives).
/// Returns the number of sessions cleared.
#[must_use]
pub fn disconnect_host_sessions(host: &str) -> usize {
    #[cfg(windows)]
    {
        windows_impl::disconnect_host_sessions(host)
    }
    #[cfg(not(windows))]
    {
        let _ = host;
        0
    }
}

/// Lists all currently active Windows network sessions (`WNetOpenEnumW(RESOURCE_CONNECTED)`).
#[must_use]
pub fn list_active_sessions() -> Vec<ActiveNetSession> {
    #[cfg(windows)]
    {
        windows_impl::list_active_sessions()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_smb_and_webdav_addresses_cleanly() {
        let smb = normalize_remote_target(r"  smb://192.168.1.10/Builds/Drivers  ").expect("smb");
        assert_eq!(smb.protocol, NetProtocol::Smb);
        assert_eq!(smb.host, "192.168.1.10");
        assert_eq!(smb.unc_path, r"\\192.168.1.10\Builds\Drivers");
        assert_eq!(smb.share_root, r"\\192.168.1.10\Builds");

        let dav = normalize_remote_target("https://nas.local:5006/dav/projects").expect("webdav");
        assert_eq!(dav.protocol, NetProtocol::WebDav);
        assert_eq!(dav.host, "nas.local");
        assert_eq!(dav.share_root, r"\\nas.local@SSL@5006\DavWWWRoot");
        assert_eq!(dav.unc_path, r"\\nas.local@SSL@5006\DavWWWRoot\dav\projects");
        assert_eq!(dav.display_url, "https://nas.local:5006/dav/projects");

        assert!(normalize_remote_target(r"C:\Users\Test").is_none());
    }

    #[test]
    fn detects_windows_unc_auth_and_session_conflict_errors() {
        let p = Path::new(r"\\192.168.1.10\Builds");
        assert!(is_unc_auth_error(p, "Failed to read: Logon failure (os error 1326)"));
        assert!(is_unc_auth_error(p, "Failed to read: Multiple connections (os error 1219)"));
        assert!(is_unc_auth_error(p, "Failed to read: Access is denied (os error 5)"));
        assert!(!is_unc_auth_error(Path::new(r"C:\Temp"), "Access is denied (os error 5)"));
    }

    #[test]
    fn dpapi_encrypts_and_sqlite_vault_persists_connections_across_restarts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db = tmp.path().join("network_vault.db");

        let secret = "Sup3r!Nas#Pass2026";
        let cipher = protect_secret(secret).expect("dpapi protect");
        #[cfg(windows)]
        assert_ne!(cipher, secret.as_bytes());
        assert_eq!(unprotect_secret(&cipher).expect("dpapi unprotect"), secret);

        let mut vault = NetworkVault::load_from_path(&db);
        let id = vault
            .upsert(UpsertNetConnection {
                id: None,
                alias: "公司构建 NAS".to_owned(),
                protocol: NetProtocol::Smb,
                unc_path: r"\\192.168.1.10\Builds".to_owned(),
                display_url: r"\\192.168.1.10\Builds".to_owned(),
                host: "192.168.1.10".to_owned(),
                username: r"CORP\dev".to_owned(),
                password_plain: Some(secret.to_owned()),
                drive_letter: Some("Z:".to_owned()),
                pinned: true,
                last_status: NetConnStatus::Connected,
                last_error: String::new(),
                bump_connected: true,
            })
            .expect("upsert");

        // Reload from SQLite simulating OS reboot
        let reloaded = NetworkVault::load_from_path(&db);
        assert_eq!(reloaded.connections.len(), 1);
        let rec = &reloaded.connections[0];
        assert_eq!(rec.id, id);
        assert_eq!(rec.alias, "公司构建 NAS");
        assert_eq!(rec.username, r"CORP\dev");
        assert!(rec.has_password);
        assert_eq!(rec.decrypt_password().as_deref(), Some(secret));
        assert_eq!(rec.connect_count, 1);

        // Verify password is NOT stored in plaintext inside the SQLite database file
        #[cfg(windows)]
        {
            let raw_db = std::fs::read(&db).expect("read db");
            assert!(!raw_db.windows(secret.len()).any(|w| w == secret.as_bytes()), "plaintext password must never appear in SQLite file");
        }
    }
}
