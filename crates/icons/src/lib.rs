//! Shared Lucide UI iconography (`lucide-icons`) and colorful VS Code Material file/folder SVG
//! renderer (`resvg` + `tiny-skia`) for ArtCraft ecosystem applications.
//!
//! - **UI icons**: powered by [`lucide_icons::Icon`] (1,500+ official Lucide icons, ISC / MIT)
//!   via `LUCIDE_FONT_BYTES` registered as a dedicated `egui` font family (`"lucide"`).
//! - **File & folder icons**: powered by curated MIT-licensed SVGs from
//!   `material-extensions/vscode-material-icon-theme`, rasterized on demand into DPI-aware
//!   straight-RGBA `egui::TextureHandle`s with original full-color palettes preserved.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

mod fluent;

pub use craft_sys_icons::{NativeIconRgba, NativeIconSize, NativeStockIcon};
use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use egui::{
    Color32, ColorImage, Context, CornerRadius, FontData, FontFamily, FontId, Id, Painter, Pos2, Rect, Stroke, StrokeKind, TextureHandle,
    TextureOptions, Vec2,
};
pub use fluent::{FluentColorIcon, FluentDuotoneIcon, FluentUiIcon, paint_fluent_color, paint_fluent_duotone, paint_fluent_ui};
pub use lucide_icons::{Icon as LucideIcon, LUCIDE_FONT_BYTES};
use resvg::usvg;
use tiny_skia::{Pixmap, Transform};

/// Named `egui::FontFamily` under which the bundled Lucide TTF font is registered.
pub const LUCIDE_FONT_FAMILY: &str = "lucide";

const LUCIDE_INSTALLED_KEY: &str = "craft_icons_lucide_font_installed";
const MATERIAL_CACHE_KEY: &str = "craft_icons_material_svg_cache";
const NATIVE_CACHE_KEY: &str = "craft_icons_native_os_cache";

/// Preferred iconography source for file and folder entries across Craft apps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FileIconSource {
    /// Curated full-color VS Code Material Icon Theme SVGs (ideal for code editors).
    #[default]
    Material,
    /// Host OS native file/folder icons (Windows Shell / macOS / Linux) with Material fallback.
    Native,
}

/// Ensures the bundled Lucide icon font (`lucide_icons::LUCIDE_FONT_BYTES`) is installed in `ctx`.
///
/// Safe and cheap to call repeatedly; performs a single idempotent `ctx.add_font(...)` per context.
pub fn ensure_lucide_font_installed(ctx: &Context) {
    let key = Id::NULL.with(LUCIDE_INSTALLED_KEY);
    let already = ctx.data_mut(|d| d.get_temp::<bool>(key).unwrap_or(false));
    if already {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(key, true));
    ctx.add_font(FontInsert::new(
        "craft_icons_lucide",
        FontData::from_static(LUCIDE_FONT_BYTES),
        vec![InsertFontFamily { family: FontFamily::Name(LUCIDE_FONT_FAMILY.into()), priority: FontPriority::Highest }],
    ));
}

/// Paints any official [`LucideIcon`] optically centered inside `rect` in semantic `color`.
///
/// Uses `galley.mesh_bounds.center()` rather than `Align2::CENTER_CENTER` because `lucide.ttf`
/// has asymmetric ascender/descender font metrics that otherwise shift icon glyphs ~2px upward
/// relative to adjacent CJK/Latin text and surrounding button geometry.
pub fn paint_lucide(painter: &Painter, rect: Rect, icon: LucideIcon, color: Color32) {
    ensure_lucide_font_installed(painter.ctx());
    let size = rect.width().min(rect.height()).max(8.0);
    let glyph = char::from(icon).to_string();
    let font = FontId::new(size, FontFamily::Name(LUCIDE_FONT_FAMILY.into()));
    let galley = painter.layout_no_wrap(glyph, font, color);
    let mb = galley.mesh_bounds;
    let center_offset = if mb.is_finite() && mb.width() > 0.5 && mb.height() > 0.5 { mb.center().to_vec2() } else { galley.size() * 0.5 };
    let pos = Pos2::new((rect.center().x - center_offset.x).round(), (rect.center().y - center_offset.y).round());
    painter.galley(pos, galley, color);
}

/// Curated full-color file and folder icons sourced from MIT-licensed `vscode-material-icon-theme`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileIcon {
    // Programming & Scripting
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Cpp,
    C,
    CSharp,
    Go,
    Java,
    Kotlin,
    Swift,
    Lua,
    Ruby,
    Php,
    R,
    Html,
    Css,
    Sass,
    Vue,
    Svelte,
    React,
    Console,
    Shader,
    Jupyter,
    Tex,
    // Docs, Config & Tabular Data
    Markdown,
    Json,
    Yaml,
    Xml,
    Table,
    Document,
    Word,
    PowerPoint,
    Pdf,
    Git,
    Docker,
    Lock,
    Settings,
    // Visual, 3D, Weights & Binary Assets
    Image,
    Svg,
    Video,
    Audio,
    Model3d,
    Database,
    Archive,
    Executable,
    DefaultFile,
    // Folders (Closed & Open)
    FolderBase,
    FolderBaseOpen,
    FolderSrc,
    FolderSrcOpen,
    FolderDocs,
    FolderDocsOpen,
    FolderImages,
    FolderImagesOpen,
    FolderScripts,
    FolderScriptsOpen,
    FolderConfig,
    FolderConfigOpen,
    FolderTest,
    FolderTestOpen,
    FolderDatabase,
    FolderDatabaseOpen,
    FolderResource,
    FolderResourceOpen,
    FolderApp,
    FolderAppOpen,
}

impl FileIcon {
    /// Complete catalog of bundled Material SVGs (verified by unit tests).
    #[cfg(test)]
    pub const ALL: &'static [Self] = &[
        Self::Rust,
        Self::Python,
        Self::JavaScript,
        Self::TypeScript,
        Self::Cpp,
        Self::C,
        Self::CSharp,
        Self::Go,
        Self::Java,
        Self::Kotlin,
        Self::Swift,
        Self::Lua,
        Self::Ruby,
        Self::Php,
        Self::R,
        Self::Html,
        Self::Css,
        Self::Sass,
        Self::Vue,
        Self::Svelte,
        Self::React,
        Self::Console,
        Self::Shader,
        Self::Jupyter,
        Self::Tex,
        Self::Markdown,
        Self::Json,
        Self::Yaml,
        Self::Xml,
        Self::Table,
        Self::Document,
        Self::Word,
        Self::PowerPoint,
        Self::Pdf,
        Self::Git,
        Self::Docker,
        Self::Lock,
        Self::Settings,
        Self::Image,
        Self::Svg,
        Self::Video,
        Self::Audio,
        Self::Model3d,
        Self::Database,
        Self::Archive,
        Self::Executable,
        Self::DefaultFile,
        Self::FolderBase,
        Self::FolderBaseOpen,
        Self::FolderSrc,
        Self::FolderSrcOpen,
        Self::FolderDocs,
        Self::FolderDocsOpen,
        Self::FolderImages,
        Self::FolderImagesOpen,
        Self::FolderScripts,
        Self::FolderScriptsOpen,
        Self::FolderConfig,
        Self::FolderConfigOpen,
        Self::FolderTest,
        Self::FolderTestOpen,
        Self::FolderDatabase,
        Self::FolderDatabaseOpen,
        Self::FolderResource,
        Self::FolderResourceOpen,
        Self::FolderApp,
        Self::FolderAppOpen,
    ];

    /// Embedded raw SVG bytes for this Material icon.
    #[must_use]
    pub const fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Rust => include_bytes!("../assets/material/rust.svg"),
            Self::Python => include_bytes!("../assets/material/python.svg"),
            Self::JavaScript => include_bytes!("../assets/material/javascript.svg"),
            Self::TypeScript => include_bytes!("../assets/material/typescript.svg"),
            Self::Cpp => include_bytes!("../assets/material/cpp.svg"),
            Self::C => include_bytes!("../assets/material/c.svg"),
            Self::CSharp => include_bytes!("../assets/material/csharp.svg"),
            Self::Go => include_bytes!("../assets/material/go.svg"),
            Self::Java => include_bytes!("../assets/material/java.svg"),
            Self::Kotlin => include_bytes!("../assets/material/kotlin.svg"),
            Self::Swift => include_bytes!("../assets/material/swift.svg"),
            Self::Lua => include_bytes!("../assets/material/lua.svg"),
            Self::Ruby => include_bytes!("../assets/material/ruby.svg"),
            Self::Php => include_bytes!("../assets/material/php.svg"),
            Self::R => include_bytes!("../assets/material/r.svg"),
            Self::Html => include_bytes!("../assets/material/html.svg"),
            Self::Css => include_bytes!("../assets/material/css.svg"),
            Self::Sass => include_bytes!("../assets/material/sass.svg"),
            Self::Vue => include_bytes!("../assets/material/vue.svg"),
            Self::Svelte => include_bytes!("../assets/material/svelte.svg"),
            Self::React => include_bytes!("../assets/material/react.svg"),
            Self::Console => include_bytes!("../assets/material/console.svg"),
            Self::Shader => include_bytes!("../assets/material/shader.svg"),
            Self::Jupyter => include_bytes!("../assets/material/jupyter.svg"),
            Self::Tex => include_bytes!("../assets/material/tex.svg"),
            Self::Markdown => include_bytes!("../assets/material/markdown.svg"),
            Self::Json => include_bytes!("../assets/material/json.svg"),
            Self::Yaml => include_bytes!("../assets/material/yaml.svg"),
            Self::Xml => include_bytes!("../assets/material/xml.svg"),
            Self::Table => include_bytes!("../assets/material/table.svg"),
            Self::Document => include_bytes!("../assets/material/document.svg"),
            Self::Word => include_bytes!("../assets/material/word.svg"),
            Self::PowerPoint => include_bytes!("../assets/material/powerpoint.svg"),
            Self::Pdf => include_bytes!("../assets/material/pdf.svg"),
            Self::Git => include_bytes!("../assets/material/git.svg"),
            Self::Docker => include_bytes!("../assets/material/docker.svg"),
            Self::Lock => include_bytes!("../assets/material/lock.svg"),
            Self::Settings => include_bytes!("../assets/material/settings.svg"),
            Self::Image => include_bytes!("../assets/material/image.svg"),
            Self::Svg => include_bytes!("../assets/material/svg.svg"),
            Self::Video => include_bytes!("../assets/material/video.svg"),
            Self::Audio => include_bytes!("../assets/material/audio.svg"),
            Self::Model3d => include_bytes!("../assets/material/3d.svg"),
            Self::Database => include_bytes!("../assets/material/database.svg"),
            Self::Archive => include_bytes!("../assets/material/zip.svg"),
            Self::Executable => include_bytes!("../assets/material/exe.svg"),
            Self::DefaultFile => include_bytes!("../assets/material/file.svg"),
            Self::FolderBase => include_bytes!("../assets/material/folder-base.svg"),
            Self::FolderBaseOpen => include_bytes!("../assets/material/folder-base-open.svg"),
            Self::FolderSrc => include_bytes!("../assets/material/folder-src.svg"),
            Self::FolderSrcOpen => include_bytes!("../assets/material/folder-src-open.svg"),
            Self::FolderDocs => include_bytes!("../assets/material/folder-docs.svg"),
            Self::FolderDocsOpen => include_bytes!("../assets/material/folder-docs-open.svg"),
            Self::FolderImages => include_bytes!("../assets/material/folder-images.svg"),
            Self::FolderImagesOpen => include_bytes!("../assets/material/folder-images-open.svg"),
            Self::FolderScripts => include_bytes!("../assets/material/folder-scripts.svg"),
            Self::FolderScriptsOpen => include_bytes!("../assets/material/folder-scripts-open.svg"),
            Self::FolderConfig => include_bytes!("../assets/material/folder-config.svg"),
            Self::FolderConfigOpen => include_bytes!("../assets/material/folder-config-open.svg"),
            Self::FolderTest => include_bytes!("../assets/material/folder-test.svg"),
            Self::FolderTestOpen => include_bytes!("../assets/material/folder-test-open.svg"),
            Self::FolderDatabase => include_bytes!("../assets/material/folder-database.svg"),
            Self::FolderDatabaseOpen => include_bytes!("../assets/material/folder-database-open.svg"),
            Self::FolderResource => include_bytes!("../assets/material/folder-resource.svg"),
            Self::FolderResourceOpen => include_bytes!("../assets/material/folder-resource-open.svg"),
            Self::FolderApp => include_bytes!("../assets/material/folder-app.svg"),
            Self::FolderAppOpen => include_bytes!("../assets/material/folder-app-open.svg"),
        }
    }
}

/// Resolves the best colorful Material [`FileIcon`] for a file path by filename and extension.
#[must_use]
pub fn file_icon_for_path(path: &str) -> FileIcon {
    let p = Path::new(path);
    let file_name = p.file_name().and_then(|s| s.to_str()).unwrap_or(path).to_ascii_lowercase();
    if let Some(special) = special_filename_icon(&file_name) {
        return special;
    }
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    extension_icon(&ext)
}

fn special_filename_icon(name: &str) -> Option<FileIcon> {
    match name {
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".loreignore" => Some(FileIcon::Git),
        "dockerfile" | "docker-compose.yml" | "docker-compose.yaml" => Some(FileIcon::Docker),
        "cargo.lock" | "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock" | "uv.lock" => Some(FileIcon::Lock),
        "cargo.toml" | "rustfmt.toml" | "clippy.toml" | "deny.toml" => Some(FileIcon::Rust),
        "license" | "license-mit" | "license-apache" | "notice" => Some(FileIcon::Document),
        _ => None,
    }
}

fn extension_icon(ext: &str) -> FileIcon {
    if let Some(icon) = code_extension_icon(ext) {
        return icon;
    }
    if let Some(icon) = doc_and_config_extension_icon(ext) {
        return icon;
    }
    asset_extension_icon(ext)
}

fn code_extension_icon(ext: &str) -> Option<FileIcon> {
    match ext {
        "rs" => Some(FileIcon::Rust),
        "py" | "pyi" | "pyw" => Some(FileIcon::Python),
        "ipynb" => Some(FileIcon::Jupyter),
        "js" | "mjs" | "cjs" => Some(FileIcon::JavaScript),
        "ts" | "mts" | "cts" => Some(FileIcon::TypeScript),
        "jsx" | "tsx" => Some(FileIcon::React),
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => Some(FileIcon::Cpp),
        "c" | "h" => Some(FileIcon::C),
        "cs" => Some(FileIcon::CSharp),
        "go" => Some(FileIcon::Go),
        "java" => Some(FileIcon::Java),
        "kt" | "kts" => Some(FileIcon::Kotlin),
        "swift" => Some(FileIcon::Swift),
        "lua" => Some(FileIcon::Lua),
        "rb" => Some(FileIcon::Ruby),
        "php" => Some(FileIcon::Php),
        "r" | "rmd" => Some(FileIcon::R),
        "html" | "htm" => Some(FileIcon::Html),
        "css" => Some(FileIcon::Css),
        "scss" | "sass" => Some(FileIcon::Sass),
        "vue" => Some(FileIcon::Vue),
        "svelte" => Some(FileIcon::Svelte),
        "sh" | "bash" | "zsh" | "ps1" | "psm1" | "bat" | "cmd" => Some(FileIcon::Console),
        "wgsl" | "glsl" | "hlsl" | "vert" | "frag" | "slang" => Some(FileIcon::Shader),
        "tex" | "bib" | "sty" => Some(FileIcon::Tex),
        _ => None,
    }
}

fn doc_and_config_extension_icon(ext: &str) -> Option<FileIcon> {
    match ext {
        "md" | "markdown" | "mdx" => Some(FileIcon::Markdown),
        "json" | "jsonc" | "jsonl" | "ndjson" => Some(FileIcon::Json),
        "yml" | "yaml" => Some(FileIcon::Yaml),
        "xml" | "wxs" | "plist" | "xaml" => Some(FileIcon::Xml),
        "toml" | "ini" | "cfg" | "conf" | "env" | "properties" => Some(FileIcon::Settings),
        "csv" | "tsv" | "xlsx" | "xls" | "ods" => Some(FileIcon::Table),
        "doc" | "docx" => Some(FileIcon::Word),
        "ppt" | "pptx" => Some(FileIcon::PowerPoint),
        "pdf" => Some(FileIcon::Pdf),
        "txt" | "rtf" | "log" => Some(FileIcon::Document),
        "lock" => Some(FileIcon::Lock),
        _ => None,
    }
}

fn asset_extension_icon(ext: &str) -> FileIcon {
    match ext {
        "svg" | "svgz" => FileIcon::Svg,
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "ico" | "dds" | "tga" | "exr" | "hdr" | "psd" | "psb" | "avif" | "qoi" => {
            FileIcon::Image
        }
        "mp4" | "mov" | "mkv" | "webm" | "avi" => FileIcon::Video,
        "wav" | "mp3" | "flac" | "ogg" | "aac" => FileIcon::Audio,
        "fbx" | "glb" | "gltf" | "obj" | "stl" | "ply" | "blend" | "uasset" | "umap" | "usd" | "usda" | "usdc" | "usdz" => FileIcon::Model3d,
        "safetensors" | "pt" | "pth" | "ckpt" | "onnx" | "gguf" | "parquet" | "h5" | "hdf5" | "npz" | "npy" | "sql" | "sqlite" | "db" => {
            FileIcon::Database
        }
        "zip" | "tar" | "gz" | "tgz" | "7z" | "rar" | "zst" | "xz" => FileIcon::Archive,
        "exe" | "dll" | "so" | "dylib" | "msi" | "bin" => FileIcon::Executable,
        _ => FileIcon::DefaultFile,
    }
}

/// Resolves a semantic colorful Material folder icon for directory `name` and open/closed state.
#[must_use]
pub fn folder_icon_for_name(name: &str, open: bool) -> FileIcon {
    let seg = name.trim_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
    let pair = match seg.as_str() {
        "src" | "crates" | "lib" | "libs" | "packages" => (FileIcon::FolderSrc, FileIcon::FolderSrcOpen),
        "docs" | "doc" | "documentation" => (FileIcon::FolderDocs, FileIcon::FolderDocsOpen),
        "images" | "img" | "imgs" | "raw_images" | "textures" | "photos" | "screenshots" => (FileIcon::FolderImages, FileIcon::FolderImagesOpen),
        "scripts" | "script" | "tools" | "xtask" => (FileIcon::FolderScripts, FileIcon::FolderScriptsOpen),
        "config" | "configs" | ".github" | ".cargo" | "settings" => (FileIcon::FolderConfig, FileIcon::FolderConfigOpen),
        "tests" | "test" | "benches" | "spec" => (FileIcon::FolderTest, FileIcon::FolderTestOpen),
        "checkpoints" | "weights" | "models" | "data" | "datasets" | "db" => (FileIcon::FolderDatabase, FileIcon::FolderDatabaseOpen),
        "assets" | "resources" | "res" | "design" | "media" => (FileIcon::FolderResource, FileIcon::FolderResourceOpen),
        "app" | "apps" => (FileIcon::FolderApp, FileIcon::FolderAppOpen),
        _ => (FileIcon::FolderBase, FileIcon::FolderBaseOpen),
    };
    if open { pair.1 } else { pair.0 }
}

impl FileIcon {
    /// Returns `true` for folder icons, which receive a calmer muted slate-mineral tint so
    /// files inside the tree remain the primary visual focus.
    #[must_use]
    pub const fn is_folder(self) -> bool {
        matches!(
            self,
            Self::FolderBase
                | Self::FolderBaseOpen
                | Self::FolderSrc
                | Self::FolderSrcOpen
                | Self::FolderDocs
                | Self::FolderDocsOpen
                | Self::FolderImages
                | Self::FolderImagesOpen
                | Self::FolderScripts
                | Self::FolderScriptsOpen
                | Self::FolderConfig
                | Self::FolderConfigOpen
                | Self::FolderTest
                | Self::FolderTestOpen
                | Self::FolderDatabase
                | Self::FolderDatabaseOpen
                | Self::FolderResource
                | Self::FolderResourceOpen
                | Self::FolderApp
                | Self::FolderAppOpen
        )
    }
}

fn harmonize_mineral_rgb(r: u8, g: u8, b: u8, is_folder: bool) -> [u8; 3] {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let l = (max + min) * 0.5;
    // Preserve pure neutral white/gray/black glyph strokes and inner letterforms untouched.
    if delta < 0.06 || l > 0.88 || l < 0.12 {
        return [r, g, b];
    }

    let s = delta / (1.0 - (2.0 * l - 1.0).abs()).max(1e-5);
    let h = if (max - rf).abs() < 1e-6 {
        ((gf - bf) / delta).rem_euclid(6.0)
    } else if (max - gf).abs() < 1e-6 {
        (bf - rf) / delta + 2.0
    } else {
        (rf - gf) / delta + 4.0
    };

    // Pull harsh Material candy chroma into a refined mineral & ink palette while keeping iconic hue identity.
    let (s_new, l_new) = if is_folder {
        ((s * 0.32).min(0.28), (0.51 + (l - 0.50) * 0.58).clamp(0.22, 0.80))
    } else {
        ((s * 0.56).min(0.50), (0.49 + (l - 0.50) * 0.70).clamp(0.20, 0.82))
    };

    let c = (1.0 - (2.0 * l_new - 1.0).abs()) * s_new;
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let m = l_new - c * 0.5;
    let (r1, g1, b1) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to_u8 = |v: f32| -> u8 { ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8 };
    [to_u8(r1), to_u8(g1), to_u8(b1)]
}

#[derive(Clone, Default)]
struct MaterialTextureCache {
    entries: Arc<Mutex<HashMap<(FileIcon, u32), TextureHandle>>>,
}

fn rasterize_material_svg(icon: FileIcon, px: u32) -> Option<ColorImage> {
    let tree = usvg::Tree::from_data(icon.svg_bytes(), &usvg::Options::default()).ok()?;
    let mut pixmap = Pixmap::new(px, px)?;
    let sz = tree.size();
    let sx = px as f32 / sz.width().max(1.0);
    let sy = px as f32 / sz.height().max(1.0);
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());

    // Unpremultiply RGBA and harmonize Material pigments into the studio mineral & ink palette.
    let is_folder = icon.is_folder();
    let mut rgba = Vec::with_capacity(pixmap.data().len());
    for &[r, g, b, a] in pixmap.data().as_chunks::<4>().0 {
        if a == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let (ur, ug, ub) = if a == 255 {
                (r, g, b)
            } else {
                let af = f32::from(a) / 255.0;
                let unpremul = |c: u8| -> u8 { (f32::from(c) / af).round().clamp(0.0, 255.0) as u8 };
                (unpremul(r), unpremul(g), unpremul(b))
            };
            let [hr, hg, hb] = harmonize_mineral_rgb(ur, ug, ub, is_folder);
            rgba.extend_from_slice(&[hr, hg, hb, a]);
        }
    }
    let dim = usize::try_from(px).ok()?;
    Some(ColorImage::from_rgba_unmultiplied([dim, dim], &rgba))
}

fn resolve_material_texture(ctx: &Context, icon: FileIcon, physical_px: u32) -> Option<egui::TextureId> {
    let cache_id = Id::NULL.with(MATERIAL_CACHE_KEY);
    let cache = ctx.data_mut(|d| d.get_temp_mut_or_default::<MaterialTextureCache>(cache_id).clone());
    if let Ok(guard) = cache.entries.lock()
        && let Some(handle) = guard.get(&(icon, physical_px))
    {
        return Some(handle.id());
    }
    let image = rasterize_material_svg(icon, physical_px)?;
    let handle = ctx.load_texture(format!("craft_mat_{icon:?}_{physical_px}"), image, TextureOptions::LINEAR);
    let tex_id = handle.id();
    if let Ok(mut guard) = cache.entries.lock() {
        guard.insert((icon, physical_px), handle);
    }
    Some(tex_id)
}

/// Paints a crisp DPI-snapped full-color Material file/folder icon centered inside `rect`.
pub fn paint_file_icon(painter: &Painter, rect: Rect, icon: FileIcon) {
    let size_pt = rect.width().min(rect.height()).max(8.0);
    let ctx = painter.ctx();
    let ppp = ctx.pixels_per_point().clamp(1.0, 4.0);
    let raw_px = (size_pt * ppp * 1.25).ceil() as u32;
    let bucket_px = raw_px.clamp(20, 96).div_ceil(4) * 4;
    if let Some(tex_id) = resolve_material_texture(ctx, icon, bucket_px) {
        let draw_rect = Rect::from_center_size(Pos2::new(rect.center().x.round(), rect.center().y.round()), Vec2::splat(size_pt));
        painter.image(tex_id, draw_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum NativeTexKey {
    Folder { open: bool, px: u32 },
    Extension { ext: String, px: u32 },
    RealPath { path: String, px: u32 },
    Stock { kind: NativeStockIcon, px: u32 },
}

const MAX_NATIVE_TEXTURES: usize = 384;

#[derive(Default)]
struct BoundedNativeTextures {
    map: HashMap<NativeTexKey, TextureHandle>,
    order: std::collections::VecDeque<NativeTexKey>,
}

#[derive(Clone, Default)]
struct NativeTextureCache {
    entries: Arc<Mutex<BoundedNativeTextures>>,
}

fn native_size_for_px(px: u32) -> NativeIconSize {
    if px > 30 { NativeIconSize::Large } else { NativeIconSize::Small }
}

/// Snaps an icon draw rectangle to exact physical device pixels so 1px icon strokes never
/// alias or clip on fractional DPI scales (125%, 150%, 175%).
fn snap_icon_rect(rect: Rect, size_pt: f32, ppp: f32) -> (Rect, u32) {
    let ppp = ppp.clamp(1.0, 4.0);
    let px = (size_pt * ppp).round().clamp(12.0, 128.0) as u32;
    let snapped_w = px as f32 / ppp;
    let min_x = ((rect.center().x - snapped_w * 0.5) * ppp).round() / ppp;
    let min_y = ((rect.center().y - snapped_w * 0.5) * ppp).round() / ppp;
    (Rect::from_min_size(Pos2::new(min_x, min_y), Vec2::splat(snapped_w)), px)
}

/// Premultiplied area-average resampler for crisp downscaling of native Windows Shell bitmaps
/// (e.g. `32×32` -> `20×20` at 125% DPI) without dropping 1px top/bottom borders.
fn resample_rgba_area(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut dst = vec![0_u8; (dw as usize) * (dh as usize) * 4];
    let sx_scale = sw as f32 / dw as f32;
    let sy_scale = sh as f32 / dh as f32;
    for dy in 0..dh {
        let y0 = dy as f32 * sy_scale;
        let y1 = (dy + 1) as f32 * sy_scale;
        let iy0 = (y0.floor() as u32).min(sh.saturating_sub(1));
        let iy1 = (y1.ceil() as u32).min(sh).max(iy0 + 1);
        for dx in 0..dw {
            let x0 = dx as f32 * sx_scale;
            let x1 = (dx + 1) as f32 * sx_scale;
            let ix0 = (x0.floor() as u32).min(sw.saturating_sub(1));
            let ix1 = (x1.ceil() as u32).min(sw).max(ix0 + 1);

            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;
            let mut acc_w = 0.0_f32;

            for sy in iy0..iy1 {
                let wy = ((sy + 1) as f32).min(y1) - (sy as f32).max(y0);
                if wy <= 0.0 {
                    continue;
                }
                for sx in ix0..ix1 {
                    let wx = ((sx + 1) as f32).min(x1) - (sx as f32).max(x0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let w = wx * wy;
                    let idx = ((sy * sw + sx) as usize) * 4;
                    let a = f32::from(src[idx + 3]) / 255.0;
                    acc_r += f32::from(src[idx]) * a * w;
                    acc_g += f32::from(src[idx + 1]) * a * w;
                    acc_b += f32::from(src[idx + 2]) * a * w;
                    acc_a += a * w;
                    acc_w += w;
                }
            }
            let out_idx = ((dy * dw + dx) as usize) * 4;
            if acc_w > 0.0 && acc_a > 1e-4 {
                let norm_a = (acc_a / acc_w).clamp(0.0, 1.0);
                dst[out_idx] = (acc_r / acc_a).round().clamp(0.0, 255.0) as u8;
                dst[out_idx + 1] = (acc_g / acc_a).round().clamp(0.0, 255.0) as u8;
                dst[out_idx + 2] = (acc_b / acc_a).round().clamp(0.0, 255.0) as u8;
                dst[out_idx + 3] = (norm_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    dst
}

fn resolve_native_texture(ctx: &Context, key: NativeTexKey) -> Option<egui::TextureId> {
    let cache_id = Id::NULL.with(NATIVE_CACHE_KEY);
    let cache = ctx.data_mut(|d| d.get_temp_mut_or_default::<NativeTextureCache>(cache_id).clone());
    if let Ok(guard) = cache.entries.lock()
        && let Some(handle) = guard.map.get(&key)
    {
        return Some(handle.id());
    }

    let (raw, target_px) = match &key {
        NativeTexKey::Folder { open, px } => (craft_sys_icons::folder_icon_rgba(*open, native_size_for_px(*px)), *px),
        NativeTexKey::Extension { ext, px } => (craft_sys_icons::file_icon_rgba(ext, native_size_for_px(*px)), *px),
        NativeTexKey::RealPath { path, px } => (craft_sys_icons::real_path_icon_rgba(path, native_size_for_px(*px)), *px),
        NativeTexKey::Stock { kind, px } => (craft_sys_icons::stock_icon_rgba(*kind, native_size_for_px(*px)), *px),
    };
    let handle = raw.and_then(|icon| {
        if icon.width == 0 || icon.height == 0 {
            return None;
        }
        let rgba = resample_rgba_area(&icon.rgba, icon.width, icon.height, target_px, target_px);
        let px_usize = usize::try_from(target_px).ok()?;
        let img = ColorImage::from_rgba_unmultiplied([px_usize, px_usize], &rgba);
        Some(ctx.load_texture(format!("craft_sys_{key:?}"), img, TextureOptions::LINEAR))
    })?;
    let tex_id = handle.id();
    if let Ok(mut guard) = cache.entries.lock() {
        if !guard.map.contains_key(&key) {
            if guard.map.len() >= MAX_NATIVE_TEXTURES
                && let Some(old) = guard.order.pop_front()
            {
                guard.map.remove(&old);
            }
            guard.order.push_back(key.clone());
        }
        guard.map.insert(key, handle);
    }
    Some(tex_id)
}

/// Paints the host OS native icon for a file path (no disk access), falling back to Material SVG
/// on platforms or headless environments without native shell icon extraction.
pub fn paint_native_file_icon(painter: &Painter, rect: Rect, path: &str) {
    let ctx = painter.ctx();
    let size_pt = rect.width().min(rect.height()).max(8.0);
    let (draw_rect, px) = snap_icon_rect(rect, size_pt, ctx.pixels_per_point());
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if let Some(tex_id) = resolve_native_texture(ctx, NativeTexKey::Extension { ext, px }) {
        painter.image(tex_id, draw_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    } else {
        paint_file_icon(painter, rect, file_icon_for_path(path));
    }
}

/// Paints the host OS native folder icon (closed or open), falling back to Material SVG if unavailable.
pub fn paint_native_folder_icon(painter: &Painter, rect: Rect, name: &str, open: bool) {
    let ctx = painter.ctx();
    let size_pt = rect.width().min(rect.height()).max(8.0);
    let (draw_rect, px) = snap_icon_rect(rect, size_pt, ctx.pixels_per_point());
    if let Some(tex_id) = resolve_native_texture(ctx, NativeTexKey::Folder { open, px }) {
        painter.image(tex_id, draw_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    } else {
        paint_file_icon(painter, rect, folder_icon_for_name(name, open));
    }
}

/// Paints a real existing filesystem location's native OS Shell icon (`Desktop`, `Downloads`,
/// `Documents`, `Pictures`, `C:\`, `D:\`, etc.), falling back to generic folder/file icon.
pub fn paint_native_real_path_icon(painter: &Painter, rect: Rect, path: &str, is_dir: bool) {
    let ctx = painter.ctx();
    let size_pt = rect.width().min(rect.height()).max(8.0);
    let (draw_rect, px) = snap_icon_rect(rect, size_pt, ctx.pixels_per_point());
    if let Some(tex_id) = resolve_native_texture(ctx, NativeTexKey::RealPath { path: path.to_ascii_lowercase(), px }) {
        painter.image(tex_id, draw_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    } else if is_dir {
        paint_native_folder_icon(painter, rect, path, false);
    } else {
        paint_native_file_icon(painter, rect, path);
    }
}

/// Paints a standard OS Shell stock icon (`This PC`, `DriveFixed`, `DriveNet`, `RecycleBinEmpty`, etc.).
pub fn paint_native_stock_icon(painter: &Painter, rect: Rect, kind: NativeStockIcon) {
    let ctx = painter.ctx();
    let size_pt = rect.width().min(rect.height()).max(8.0);
    let (draw_rect, px) = snap_icon_rect(rect, size_pt, ctx.pixels_per_point());
    if let Some(tex_id) = resolve_native_texture(ctx, NativeTexKey::Stock { kind, px }) {
        painter.image(tex_id, draw_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    } else {
        paint_lucide(painter, rect, LucideIcon::HardDrive, Color32::from_gray(120));
    }
}

/// Paints a file icon using the requested [`FileIconSource`].
pub fn paint_file_icon_with_source(painter: &Painter, rect: Rect, path: &str, source: FileIconSource) {
    match source {
        FileIconSource::Material => paint_file_icon(painter, rect, file_icon_for_path(path)),
        FileIconSource::Native => paint_native_file_icon(painter, rect, path),
    }
}

/// Paints a folder icon using the requested [`FileIconSource`].
pub fn paint_folder_icon_with_source(painter: &Painter, rect: Rect, name: &str, open: bool, source: FileIconSource) {
    match source {
        FileIconSource::Material => paint_file_icon(painter, rect, folder_icon_for_name(name, open)),
        FileIconSource::Native => paint_native_folder_icon(painter, rect, name, open),
    }
}

/// Paints a crisp aspect-ratio-fitted thumbnail image centered inside `rect`, with optional
/// backdrop fill and subtle `1px` border (Windows Explorer / macOS Finder grid-tile style).
pub fn paint_fitted_thumbnail(painter: &Painter, rect: Rect, texture: &TextureHandle, rounding: f32, border: Color32, backdrop: Option<Color32>) {
    let [tw, th] = texture.size();
    if tw == 0 || th == 0 || rect.width() <= 1.0 || rect.height() <= 1.0 {
        return;
    }
    let scale = (rect.width() / tw as f32).min(rect.height() / th as f32);
    let draw_size = Vec2::new((tw as f32 * scale).round().max(1.0), (th as f32 * scale).round().max(1.0));
    let draw_rect = Rect::from_center_size(Pos2::new(rect.center().x.round(), rect.center().y.round()), draw_size);
    let cr = CornerRadius::same(rounding.round().clamp(0.0, 16.0) as u8);
    if let Some(bg) = backdrop {
        painter.rect_filled(draw_rect, cr, bg);
    }
    painter.add(
        egui::epaint::RectShape::filled(draw_rect, cr, Color32::WHITE)
            .with_texture(texture.id(), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))),
    );
    if border != Color32::TRANSPARENT {
        painter.rect_stroke(draw_rect, cr, Stroke::new(1.0, border), StrokeKind::Inside);
    }
}

/// Encodes one or more square `ColorImage` bitmaps into a standard multi-size 32-bit BGRA `.ico`.
#[must_use]
pub fn encode_ico_from_images(images: &[ColorImage]) -> Vec<u8> {
    let valid: Vec<&ColorImage> = images
        .iter()
        .filter(|img| img.size[0] == img.size[1] && (1..=256).contains(&img.size[0]))
        .collect();
    let count = valid.len() as u16;
    let mut dibs: Vec<Vec<u8>> = Vec::with_capacity(valid.len());
    for img in &valid {
        let w = img.size[0];
        let h = img.size[1];
        let and_row = (w.div_ceil(32)) * 4;
        let xor_bytes = w * h * 4;
        let and_bytes = and_row * h;
        let mut dib = Vec::with_capacity(40 + xor_bytes + and_bytes);
        dib.extend_from_slice(&40_u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
        dib.extend_from_slice(&((h * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
        dib.extend_from_slice(&1_u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32_u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0_u32.to_le_bytes()); // biCompression (BI_RGB)
        dib.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes()); // biSizeImage
        dib.extend_from_slice(&0_i32.to_le_bytes()); // biXPelsPerMeter
        dib.extend_from_slice(&0_i32.to_le_bytes()); // biYPelsPerMeter
        dib.extend_from_slice(&0_u32.to_le_bytes()); // biClrUsed
        dib.extend_from_slice(&0_u32.to_le_bytes()); // biClrImportant
        // Bottom-up 32-bit BGRA pixel rows
        for y in (0..h).rev() {
            for x in 0..w {
                let px = img.pixels[y * w + x];
                dib.extend_from_slice(&[px.b(), px.g(), px.r(), px.a()]);
            }
        }
        // Bottom-up 1-bpp AND mask (transparent when alpha == 0)
        for y in (0..h).rev() {
            let mut row = vec![0_u8; and_row];
            for x in 0..w {
                if img.pixels[y * w + x].a() == 0 {
                    row[x / 8] |= 1_u8 << (7 - (x % 8));
                }
            }
            dib.extend_from_slice(&row);
        }
        dibs.push(dib);
    }

    let header_len = 6 + valid.len() * 16;
    let total_len: usize = header_len + dibs.iter().map(Vec::len).sum::<usize>();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&0_u16.to_le_bytes()); // idReserved
    out.extend_from_slice(&1_u16.to_le_bytes()); // idType (ICO)
    out.extend_from_slice(&count.to_le_bytes()); // idCount

    let mut offset = header_len as u32;
    for (img, dib) in valid.iter().zip(dibs.iter()) {
        let dim = if img.size[0] >= 256 { 0_u8 } else { img.size[0] as u8 };
        out.push(dim); // bWidth
        out.push(dim); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1_u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32_u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(dib.len() as u32).to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset = offset.saturating_add(dib.len() as u32);
    }
    for dib in dibs {
        out.extend_from_slice(&dib);
    }
    out
}

/// Materializes crisp multi-DPI Fluent/Material `.ico` files (`pin_group.ico`, `archive.ico`,
/// `terminal.ico`, `disk_analyze.ico`) inside `dir` for Windows Explorer shell context menus.
pub fn ensure_filecraft_shell_icons(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    enum IconSource {
        Fluent(FluentColorIcon),
        Material(FileIcon),
    }
    let specs: [(&str, IconSource); 4] = [
        ("pin_group.ico", IconSource::Fluent(FluentColorIcon::Pin)),
        ("archive.ico", IconSource::Material(FileIcon::Archive)),
        ("terminal.ico", IconSource::Material(FileIcon::Console)),
        ("disk_analyze.ico", IconSource::Fluent(FluentColorIcon::Database)),
    ];
    let sizes = [16_u32, 24, 32, 48];
    for (file_name, src) in specs {
        let path = dir.join(file_name);
        if path.is_file() && std::fs::metadata(&path).is_ok_and(|m| m.len() > 256) {
            continue;
        }
        let images: Vec<ColorImage> = sizes
            .iter()
            .filter_map(|&px| match src {
                IconSource::Fluent(ic) => fluent::rasterize_svg_str(ic.svg_source(), px),
                IconSource::Material(ic) => rasterize_material_svg(ic, px),
            })
            .collect();
        if images.is_empty() {
            continue;
        }
        let bytes = encode_ico_from_images(&images);
        let _ = std::fs::write(&path, bytes);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{FileIcon, LUCIDE_FONT_BYTES, LucideIcon, file_icon_for_path, folder_icon_for_name, rasterize_material_svg};

    #[test]
    fn lucide_font_bytes_and_glyphs_are_available() {
        assert!(LUCIDE_FONT_BYTES.len() > 100_000);
        assert_ne!(char::from(LucideIcon::Search), char::from(LucideIcon::GitBranch));
    }

    #[test]
    fn all_curated_material_svgs_parse_and_rasterize() {
        for &icon in FileIcon::ALL {
            let img = rasterize_material_svg(icon, 32).expect("valid material svg");
            assert_eq!(img.size, [32, 32]);
            let visible = img.pixels.iter().filter(|p| p.a() > 0).count();
            assert!(visible > 24, "material icon {icon:?} produced too few visible pixels ({visible})");
        }
    }

    #[test]
    fn maps_common_files_and_folders_to_expected_material_icons() {
        assert_eq!(file_icon_for_path("scripts/preprocess.py"), FileIcon::Python);
        assert_eq!(file_icon_for_path("src/main.rs"), FileIcon::Rust);
        assert_eq!(file_icon_for_path("docs/03_Cover_Letter.docx"), FileIcon::Word);
        assert_eq!(file_icon_for_path("metrics.csv"), FileIcon::Table);
        assert_eq!(file_icon_for_path("scripts/lab_notes.md"), FileIcon::Markdown);
        assert_eq!(file_icon_for_path("raw_images/fundus_001.png"), FileIcon::Image);
        assert_eq!(file_icon_for_path("checkpoints/unet_ep40.safetensors"), FileIcon::Database);
        assert_eq!(folder_icon_for_name("raw_images/", true), FileIcon::FolderImagesOpen);
        assert_eq!(folder_icon_for_name("checkpoints/", false), FileIcon::FolderDatabase);
        assert_eq!(folder_icon_for_name("scripts/", true), FileIcon::FolderScriptsOpen);
        assert_eq!(folder_icon_for_name("docs/", false), FileIcon::FolderDocs);
    }
}
