# craft-libs-ext

Shared pure-Rust extension workspace aligned 1:1 with [`storytold/craft-libs`](https://github.com/storytold/craft-libs) conventions (`crates/<capability>` layout, `craft-<capability>` / `craft-<capability>-ui` crate names, `#![forbid(unsafe_code)]`, panic-free lints, Edition 2024, Rust 1.95).

Reused across **LoreCraft**, **TextCraft**, **ZipCraft**, and future x-craft desktop workstations (such as **CompareCraft** and **SpaceCraft / WizTree**) so zero parser, file-tree, treemap, diff, or desktop-runtime logic is duplicated.

## Crates

| Directory | Crate | Core Dependencies | Responsibility |
| :--- | :--- | :--- | :--- |
| `crates/encoding` | `craft-encoding` | `craft-atomic`, `craft-codepage`, `craft-sniff`, `chardetng`, `encoding_rs` | 17-encoding auto-detection/decoding (UTF-8/16, GB18030, Big5, Shift_JIS, Windows-125x, OEM 437, Mac Roman), streaming decode, atomic writes, content-first binary sniffing |
| `crates/icons` | `craft-icons` | `lucide-icons`, `resvg`, `tiny-skia`, `egui` | 1,500+ Lucide UI icons via bundled TTF font + 67 curated full-color VS Code Material file/folder SVG icons with DPI-aware texture caching |
| `crates/syntax` | `craft-syntax` | `syntect` (`default-fancy`) | 40+ language incremental syntax highlighting + `.log` lexer → theme-independent `HighlightRole` spans |
| `crates/preview` | `craft-preview` | `craft-docx`, `craft-xlsx`, `craft-pptx`, `craft-pdf`, `craft-csv`, `craft-image-codecs`, `craft-psd`, `craft-svg`, `similar` | Headless content-first preview & diff engine: Word, Markdown, Spreadsheets, Slides, PDF, CSV/TSV, 25+ image formats (PSNR/SSIM/EXIF), syntax-aware text diff with inline character diff, hunk merge (`apply_hunk`), and `.patch` export |
| `crates/preview-ui` | `craft-preview-ui` | `egui`, `craft-preview`, `craft-syntax` | Reusable `egui` read-only Office/Markdown/PDF viewer (`show_document_content`), Office visual structural diff renderers, and code line highlighter |
| `crates/diff-ui` | `craft-diff-ui` | `egui`, `craft-preview`, `craft-preview-ui`, `craft-shell-ui`, `craft-syntax`, `craft-icons` | Unified multi-format visual Diff & Quick Look UI: Split/Unified syntax-highlighted text diff with inline char emphasis & hunk merge, 4-Mode image diff (Side-by-Side / Swipe / Onion / Heatmap), CSV diff, Binary inspector, and debounced `HoverPreviewController` |
| `crates/fs-tree` | `craft-fs-tree` | `ignore`, `nucleo-matcher`, `serde`, `thiserror` | Arena-backed virtual/real filesystem tree (`FsTree`), O(N) bottom-up size/count rollups, space proportion analytics (`SpaceAnalytics`, category breakdown, junk detection, Top-K), pure-Rust Squarified Treemap layout, parallel directory scanner, two-tree comparison (`diff_trees`), fuzzy search, and navigation history |
| `crates/fs-tree-ui` | `craft-fs-tree-ui` | `egui`, `craft-fs-tree`, `craft-icons`, `craft-shell-ui` | Reusable `egui` file browser components: virtualized expandable tree table with WizTree-style inline proportion bars, interactive Squarified Treemap canvas, Finder-style Grid & Miller columns, floating breadcrumb bar, and synchronized dual-pane Compare tree |
| `crates/shell-ui` | `craft-shell-ui` | `egui`, `web-time` | Unified ArtCraft floating-island design system: `CraftPalette`, elevated rounded islands, split gutters, buttons/chips/tabs/tri-state checkbox (`CheckState`), command palette, two-column settings shell, bottom-right Toast notification stack, and in-app updater toast/settings widgets (`updater_ui`) |
| `crates/app-kit` | `craft-app-kit` | `craft-atomic`, `craft-i18n`, `craft-icons`, `notify`, `png`, `sha2`, `dirs` (feature-gated) | Shared desktop runtime foundation: async OS CJK & monospace font discovery, `I18nCatalog`/`LanguagePref`, atomic JSON config & optional `SuiteThemeBridge`, PNG window icon loader, authenticated loopback single-instance IPC, recursive directory watcher, and SHA-256 Paste-to-Verify checksums |
| `crates/updater` | `craft-updater` | `craft-atomic`, `craft-update`, `ureq`, `sha2`, `zip` | Multi-threaded range-resumable HTTPS downloader (Pause/Resume/Cancel, EWMA speed/ETA, HTTPS mirror + GitHub fallback), SHA-256 verification, transactional Windows Portable ZIP/MSI self-updater with rollback, and UI-agnostic `UpdaterEngine` |
| `crates/xtask-kit` | `craft-xtask` | `resvg`, `tiny-skia`, `png` | Pure-Rust optically-sized SVG → 32/64/256px PNG + Windows `.ico` + hicolor SVG + light/dark preview sheet builder |

## Verification

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
