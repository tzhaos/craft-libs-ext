//! Shell profile definitions and automatic Windows x64 shell discovery.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Known shell families supported out of the box on Windows x64.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShellKind {
    PowerShell7,
    WindowsPowerShell,
    Cmd,
    GitBash,
    Wsl,
    Custom,
}

impl ShellKind {
    #[must_use]
    pub const fn short_badge(self) -> &'static str {
        match self {
            Self::PowerShell7 => "pwsh",
            Self::WindowsPowerShell => "ps",
            Self::Cmd => "cmd",
            Self::GitBash => "bash",
            Self::Wsl => "wsl",
            Self::Custom => "sh",
        }
    }
}

/// Formats a shell-safe path token for drag-and-drop insertion into a live terminal.
#[must_use]
pub fn quote_path_for_shell(kind: ShellKind, path: &Path) -> String {
    let raw = path.to_string_lossy();
    match kind {
        ShellKind::PowerShell7 | ShellKind::WindowsPowerShell => {
            format!("'{}'", raw.replace('\'', "''"))
        }
        ShellKind::Cmd => {
            if raw.contains([' ', '&', '(', ')', '^', '%']) {
                format!("\"{}\"", raw.replace('"', "\"\""))
            } else {
                raw.into_owned()
            }
        }
        ShellKind::GitBash => {
            let posix = windows_to_posix_path(&raw, false);
            format!("'{}'", posix.replace('\'', "'\\''"))
        }
        ShellKind::Wsl | ShellKind::Custom => {
            let posix = windows_to_posix_path(&raw, kind == ShellKind::Wsl);
            format!("'{}'", posix.replace('\'', "'\\''"))
        }
    }
}

/// Builds a shell-safe directory change command (used for FileCraft -> TermCraft CWD sync).
#[must_use]
pub fn encode_cd_command(kind: ShellKind, dir: &Path) -> String {
    let quoted = quote_path_for_shell(kind, dir);
    match kind {
        ShellKind::PowerShell7 | ShellKind::WindowsPowerShell => {
            format!("Set-Location -LiteralPath {quoted}\r")
        }
        ShellKind::Cmd => {
            let raw = dir.to_string_lossy().replace('"', "\"\"");
            format!("cd /d \"{raw}\"\r")
        }
        ShellKind::GitBash | ShellKind::Wsl | ShellKind::Custom => {
            format!("cd {quoted}\r")
        }
    }
}

fn windows_to_posix_path(raw: &str, wsl_mnt: bool) -> String {
    let b = raw.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let drive = (b[0] as char).to_ascii_lowercase();
        let rest = raw[2..].replace('\\', "/");
        let suffix = if rest.starts_with('/') { rest } else { format!("/{rest}") };
        if wsl_mnt {
            return format!("/mnt/{drive}{suffix}");
        }
        return format!("/{drive}{suffix}");
    }
    raw.replace('\\', "/")
}

/// Launch configuration for a concrete shell executable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellProfile {
    pub id: String,
    pub name: String,
    pub kind: ShellKind,
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl ShellProfile {
    #[must_use]
    pub fn custom(name: impl Into<String>, program: PathBuf, args: Vec<String>) -> Self {
        let name = name.into();
        Self { id: format!("custom:{}", name.to_lowercase()), name, kind: ShellKind::Custom, program, args }
    }
}

/// Discovers installed shells on the host in priority order (PowerShell 7 -> Windows PowerShell -> CMD -> Git Bash).
#[must_use]
pub fn discover_shell_profiles() -> Vec<ShellProfile> {
    let mut profiles = Vec::new();
    if let Some(path) = find_pwsh() {
        profiles.push(ShellProfile {
            id: "pwsh".to_owned(),
            name: "PowerShell 7".to_owned(),
            kind: ShellKind::PowerShell7,
            program: path,
            args: vec!["-NoLogo".to_owned()],
        });
    }
    if let Some(path) = find_windows_powershell() {
        profiles.push(ShellProfile {
            id: "powershell".to_owned(),
            name: "Windows PowerShell".to_owned(),
            kind: ShellKind::WindowsPowerShell,
            program: path,
            args: vec!["-NoLogo".to_owned()],
        });
    }
    if let Some(path) = find_cmd() {
        profiles.push(ShellProfile {
            id: "cmd".to_owned(),
            name: "Command Prompt".to_owned(),
            kind: ShellKind::Cmd,
            program: path,
            args: Vec::new(),
        });
    }
    if let Some(path) = find_git_bash() {
        profiles.push(ShellProfile {
            id: "git-bash".to_owned(),
            name: "Git Bash".to_owned(),
            kind: ShellKind::GitBash,
            program: path,
            args: vec!["--login".to_owned(), "-i".to_owned()],
        });
    }
    profiles.extend(discover_wsl_profiles());
    if profiles.is_empty() {
        profiles.push(fallback_profile());
    }
    profiles
}

/// Returns the highest-priority detected shell profile.
#[must_use]
pub fn default_shell_profile() -> ShellProfile {
    discover_shell_profiles().into_iter().next().unwrap_or_else(fallback_profile)
}

fn fallback_profile() -> ShellProfile {
    #[cfg(windows)]
    {
        ShellProfile {
            id: "cmd".to_owned(),
            name: "Command Prompt".to_owned(),
            kind: ShellKind::Cmd,
            program: PathBuf::from("cmd.exe"),
            args: Vec::new(),
        }
    }
    #[cfg(not(windows))]
    {
        ShellProfile { id: "sh".to_owned(), name: "Shell".to_owned(), kind: ShellKind::Custom, program: PathBuf::from("/bin/sh"), args: Vec::new() }
    }
}

fn find_pwsh() -> Option<PathBuf> {
    if let Some(found) = find_in_path("pwsh.exe") {
        return Some(found);
    }
    let candidates = [r"C:\Program Files\PowerShell\7\pwsh.exe", r"C:\Program Files\PowerShell\7-preview\pwsh.exe"];
    candidates.iter().map(PathBuf::from).find(|p| p.is_file())
}

fn find_windows_powershell() -> Option<PathBuf> {
    if let Some(found) = find_in_path("powershell.exe") {
        return Some(found);
    }
    let fallback = PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    fallback.is_file().then_some(fallback)
}

fn find_cmd() -> Option<PathBuf> {
    if let Ok(comspec) = std::env::var("COMSPEC") {
        let p = PathBuf::from(comspec);
        if p.is_file() {
            return Some(p);
        }
    }
    let fallback = PathBuf::from(r"C:\Windows\System32\cmd.exe");
    fallback.is_file().then_some(fallback)
}

fn find_git_bash() -> Option<PathBuf> {
    let candidates = [r"C:\Program Files\Git\bin\bash.exe", r"C:\Program Files\Git\usr\bin\bash.exe", r"C:\Program Files (x86)\Git\bin\bash.exe"];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    find_in_path("bash.exe").filter(|p| !is_wsl_stub(p))
}

fn is_wsl_stub(path: &Path) -> bool {
    path.to_string_lossy().to_ascii_lowercase().contains(r"\system32\bash.exe")
}

fn discover_wsl_profiles() -> Vec<ShellProfile> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let wsl_exe = PathBuf::from(r"C:\Windows\System32\wsl.exe");
        if !wsl_exe.is_file() {
            return Vec::new();
        }
        let Ok(out) = std::process::Command::new(&wsl_exe).args(["--list", "--quiet"]).creation_flags(CREATE_NO_WINDOW).output() else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        let decoded = decode_wsl_output(&out.stdout);
        decoded
            .lines()
            .map(|l| l.trim().trim_start_matches('\u{feff}'))
            .filter(|l| !l.is_empty())
            .map(|distro| ShellProfile {
                id: format!("wsl:{}", distro.to_ascii_lowercase()),
                name: format!("WSL · {distro}"),
                kind: ShellKind::Wsl,
                program: wsl_exe.clone(),
                args: vec!["-d".to_owned(), distro.to_owned()],
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(windows)]
fn decode_wsl_output(bytes: &[u8]) -> String {
    // `wsl.exe --list --quiet` outputs UTF-16LE on Windows.
    let (pairs, _) = bytes.as_chunks::<2>();
    if !pairs.is_empty() && pairs.iter().take(8).any(|c| c[1] == 0) {
        let u16s: Vec<u16> = pairs.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&u16s);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn find_in_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_at_least_one_profile() {
        let profiles = discover_shell_profiles();
        assert!(!profiles.is_empty());
        assert!(!profiles[0].name.is_empty());
    }

    #[test]
    fn detects_wsl_bash_stub() {
        assert!(is_wsl_stub(Path::new(r"C:\Windows\System32\bash.exe")));
        assert!(!is_wsl_stub(Path::new(r"C:\Program Files\Git\bin\bash.exe")));
    }

    #[test]
    fn quotes_and_encodes_cd_across_shells() {
        let dir = Path::new(r"F:\Workspace\My Folder");
        assert_eq!(encode_cd_command(ShellKind::PowerShell7, dir), "Set-Location -LiteralPath 'F:\\Workspace\\My Folder'\r");
        assert_eq!(encode_cd_command(ShellKind::Cmd, dir), "cd /d \"F:\\Workspace\\My Folder\"\r");
        assert_eq!(encode_cd_command(ShellKind::Wsl, dir), "cd '/mnt/f/Workspace/My Folder'\r");
        assert_eq!(encode_cd_command(ShellKind::GitBash, dir), "cd '/f/Workspace/My Folder'\r");
    }
}
