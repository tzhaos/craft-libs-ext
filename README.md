# craft-libs-ext

Shared pure-Rust extension workspace aligned 1:1 with [`storytold/craft-libs`](https://github.com/storytold/craft-libs) conventions (`crates/<capability>` layout, `craft-<capability>` / `craft-<capability>-ui` crate names, `#![forbid(unsafe_code)]`, panic-free lints, Edition 2024, Rust 1.95).

Reused across **LoreCraft** and **TextCraft** (and ready for any future Craft application) so zero parser, codec, encoding, or syntax logic is duplicated.

## Crates

| Directory | Crate | Official `craft-libs` & OSS Backbone | Responsibility |
| :--- | :--- | :--- | :--- |
| `crates/encoding` | `craft-encoding` | `craft-atomic`, `craft-codepage`, `craft-sniff`, `chardetng`, `encoding_rs` | 17-encoding auto-detection/decoding (UTF-8/16, GB18030, Big5, Shift_JIS, Windows-125x, OEM 437, Mac Roman), streaming decode, atomic writes, content-first binary sniffing |
| `crates/icons` | `craft-icons` | `lucide-icons`, `resvg`, `tiny-skia`, `egui`, MIT `vscode-material-icon-theme` | 1,500+ Lucide UI icons via bundled TTF font + 67 curated full-color VS Code Material file/folder SVG icons with DPI-aware texture caching |
| `crates/syntax` | `craft-syntax` | `syntect` (`default-fancy`) | 40+ language incremental syntax highlighting + `.log` lexer → theme-independent `HighlightRole` spans |
| `crates/preview` | `craft-preview` | `craft-docx`, `craft-doc-binary`, `craft-rtf`, `craft-markdown`, `craft-flow`, `craft-xlsx`, `craft-xls`, `craft-ods`, `craft-pptx`, `craft-pdf`, `craft-csv`, `craft-image-codecs`, `craft-psd`, `craft-svg`, `craft-metadata`, `craft-sniff`, `similar` | Headless content-first preview & diff engine: Word (`.docx`/`.doc`/`.rtf`), Markdown (`.md`), Spreadsheets (`.xlsx`/`.xls`/`.ods`), Slides (`.pptx`), PDF (`.pdf`), CSV/TSV, 25+ raster/game/VFX/PSD/SVG image formats with PSNR/SSIM/EXIF metadata, arbitrary text formats + 256 KB forced-text escape hatch |
| `crates/preview-ui` | `craft-preview-ui` | `egui`, `craft-preview`, `craft-syntax` | Reusable `egui` read-only document/Markdown/spreadsheet/slide/PDF viewer (`show_document_content`) and code line highlighter (`highlight_line_job`) |

## Verification

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
