//! Runtime OS CJK & monospace font discovery without embedding proprietary font files.
//!
//! Large CJK font collections (15–25 MiB) are warmed up asynchronously on a background thread so
//! cold startup stays instant while offscreen screenshot harnesses can call [`preload_cjk_sync`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use egui::{Context, FontData, FontFamily, Id};

/// Descriptor for one OS-installed monospace font selectable in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsFontChoice {
    pub label: String,
    pub path: PathBuf,
}

#[cfg(windows)]
const MONO_CANDIDATES: &[(&str, &str)] = &[
    ("Cascadia Mono", r"C:\Windows\Fonts\CascadiaMono.ttf"),
    ("Cascadia Code", r"C:\Windows\Fonts\CascadiaCode.ttf"),
    ("Consolas", r"C:\Windows\Fonts\consola.ttf"),
    ("JetBrains Mono", r"C:\Windows\Fonts\JetBrainsMono-Regular.ttf"),
    ("Fira Code", r"C:\Windows\Fonts\FiraCode-Regular.ttf"),
    ("Lucida Console", r"C:\Windows\Fonts\lucon.ttf"),
];

#[cfg(target_os = "macos")]
const MONO_CANDIDATES: &[(&str, &str)] = &[
    ("SF Mono", "/System/Library/Fonts/SFNSMono.ttf"),
    ("Menlo", "/System/Library/Fonts/Menlo.ttc"),
    ("Monaco", "/System/Library/Fonts/Monaco.ttf"),
];

#[cfg(not(any(windows, target_os = "macos")))]
const MONO_CANDIDATES: &[(&str, &str)] = &[
    ("DejaVu Sans Mono", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"),
    ("JetBrains Mono", "/usr/share/fonts/TTF/JetBrainsMono-Regular.ttf"),
    ("Liberation Mono", "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf"),
];

#[cfg(windows)]
const CJK_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\msyh.ttc",
    r"C:\Windows\Fonts\msyhl.ttc",
    r"C:\Windows\Fonts\Deng.ttf",
    r"C:\Windows\Fonts\simhei.ttf",
    r"C:\Windows\Fonts\simsun.ttc",
];

#[cfg(target_os = "macos")]
const CJK_CANDIDATES: &[&str] = &["/System/Library/Fonts/PingFang.ttc", "/System/Library/Fonts/STHeiti Medium.ttc"];

#[cfg(not(any(windows, target_os = "macos")))]
const CJK_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
];

static AVAILABLE_MONO: OnceLock<Vec<OsFontChoice>> = OnceLock::new();
static CJK_FONT_DATA: OnceLock<Option<Arc<FontData>>> = OnceLock::new();
static CJK_WARMUP_STARTED: AtomicBool = AtomicBool::new(false);

fn load_os_cjk_font() -> Option<Arc<FontData>> {
    for path in CJK_CANDIDATES {
        if Path::new(path).exists()
            && let Ok(bytes) = std::fs::read(path)
        {
            return Some(Arc::new(FontData::from_owned(bytes)));
        }
    }
    None
}

/// Discovers installed OS monospace fonts once and caches the list.
#[must_use]
pub fn discover_mono_fonts() -> &'static [OsFontChoice] {
    AVAILABLE_MONO.get_or_init(|| {
        MONO_CANDIDATES
            .iter()
            .filter_map(|(label, path)| {
                let p = PathBuf::from(path);
                p.exists().then(|| OsFontChoice { label: (*label).to_owned(), path: p })
            })
            .collect()
    })
}

/// Synchronously preloads the OS CJK font (for offscreen snapshot/screenshot harnesses).
pub fn preload_cjk_sync() {
    let _ = CJK_FONT_DATA.get_or_init(load_os_cjk_font);
}

/// Starts asynchronous OS CJK font warmup on a background thread (non-blocking startup).
pub fn start_cjk_warmup(ctx: Context) {
    if CJK_WARMUP_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        let _ = CJK_FONT_DATA.get_or_init(load_os_cjk_font);
        ctx.request_repaint();
    });
}

/// Installs OS CJK fallback font and bundled Lucide icon font into `ctx` (idempotent per `Context`).
pub fn ensure_cjk_installed(ctx: &Context) {
    craft_icons::ensure_lucide_font_installed(ctx);
    let installed_id = Id::NULL.with("craft_app_kit_cjk_font_installed");
    let already = ctx.data_mut(|d| d.get_temp::<bool>(installed_id).unwrap_or(false));
    if already {
        return;
    }
    let Some(maybe_font) = CJK_FONT_DATA.get() else {
        start_cjk_warmup(ctx.clone());
        return;
    };
    ctx.data_mut(|d| d.insert_temp(installed_id, true));
    if let Some(font_data) = maybe_font {
        ctx.add_font(FontInsert::new(
            "craft_app_kit_os_cjk",
            FontData::clone(font_data),
            vec![
                InsertFontFamily { family: FontFamily::Proportional, priority: FontPriority::Lowest },
                InsertFontFamily { family: FontFamily::Monospace, priority: FontPriority::Lowest },
            ],
        ));
    }
}
