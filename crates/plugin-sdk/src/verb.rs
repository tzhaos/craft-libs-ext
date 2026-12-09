//! Standardized cross-plugin linkage verbs (`CraftVerb`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Action dispatched across plugins and the FileCraft host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verb", rename_all = "snake_case")]
pub enum CraftVerb {
    /// Focus FileCraft on the containing folder and select `path`.
    RevealInFileCraft { path: PathBuf },
    /// Open a folder or archive inside a FileCraft tab.
    OpenPathInTab { path: PathBuf, new_tab: bool },
    /// Launch CompareCraft on two or three paths.
    ComparePaths {
        left: PathBuf,
        right: PathBuf,
        base: Option<PathBuf>,
    },
    /// Launch DiskCraft space analyzer on `root`.
    AnalyzeDiskSpace { root: PathBuf },
    /// Open ImageCraft gallery/inspector focused on `focus`.
    InspectImages { paths: Vec<PathBuf>, focus: PathBuf },
    /// Open TermCraft in `cwd` with optional command.
    OpenTerminal {
        cwd: PathBuf,
        command: Option<String>,
    },
    /// Open a Git workspace on `repo`.
    OpenGitWorkspace {
        repo: PathBuf,
        focus_file: Option<PathBuf>,
    },
    /// Open a Note workspace on `root`.
    OpenNoteWorkspace {
        root: PathBuf,
        focus_file: Option<PathBuf>,
    },
    /// Ask the host to copy UTF-8 text to the OS clipboard.
    CopyTextToClipboard { text: String },
}
