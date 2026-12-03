//! Pure-Rust incremental syntax highlighting powered by `syntect` (`default-fancy`),
//! producing theme-independent [`HighlightRole`] spans mapped onto `craft-theme` tokens.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod log_lexer;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use syntect::parsing::{ParseState, Scope, ScopeStack, ScopeStackOp, SyntaxReference, SyntaxSet};

pub use crate::log_lexer::{LOG_LANGUAGE_NAME, highlight_log_line};

/// Theme-independent semantic highlight role mapped by `ui-egui` onto `craft-theme` tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HighlightRole {
    /// Ordinary source text.
    #[default]
    Plain,
    /// Comments and documentation comments.
    Comment,
    /// Language keywords and control flow.
    Keyword,
    /// String and character literals.
    String,
    /// Numeric and boolean/constant literals.
    Number,
    /// Types, structs, traits and classes.
    Type,
    /// Function and method identifiers.
    Function,
    /// Operators, tags and punctuation.
    Operator,
    /// Markup headings and section titles.
    Heading,
    /// Log error / fatal severity tokens.
    LogError,
    /// Log warning severity tokens.
    LogWarn,
    /// Log informational severity tokens.
    LogInfo,
    /// Log debug / trace severity tokens.
    LogDebug,
}

/// A highlighted byte span inside one single line of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    /// Inclusive UTF-8 byte start within the line.
    pub start: usize,
    /// Exclusive UTF-8 byte end within the line.
    pub end: usize,
    /// Semantic highlight role for this span.
    pub role: HighlightRole,
}

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static WARMUP_STARTED: AtomicBool = AtomicBool::new(false);

/// Returns `true` if the `syntect` syntax database has finished loading into memory.
#[must_use]
pub fn is_syntax_set_ready() -> bool {
    SYNTAX_SET.get().is_some()
}

/// Starts decompressing the `syntect` syntax database once on a background thread and invokes
/// `on_ready` when complete so UI threads never stall on first file open or tab switch.
pub fn warm_up_background(on_ready: impl FnOnce() + Send + 'static) {
    if is_syntax_set_ready() || WARMUP_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new().name("craft-syntax-warmup".to_owned()).spawn(move || {
        let _ = syntax_set();
        on_ready();
    });
}

/// Returns `true` if `language_name` can highlight immediately without waiting for `syntect` warmup.
#[must_use]
pub fn is_language_ready(language_name: &str) -> bool {
    language_name == "Plain Text" || language_name == LOG_LANGUAGE_NAME || is_syntax_set_ready()
}

/// Instant, zero-blocking extension-to-language resolver for common file types.
///
/// Falls back to `syntect` only when the syntax set is already warm, guaranteeing `0 ms` UI latency
/// when opening or hydrating files before background warm-up finishes.
#[must_use]
pub fn fast_syntax_name_for_extension(ext: &str) -> String {
    let lower = ext.to_ascii_lowercase();
    let known = match lower.as_str() {
        "txt" | "text" | "csv" | "tsv" | "env" | "gitignore" => Some("Plain Text"),
        "log" => Some(LOG_LANGUAGE_NAME),
        "md" | "markdown" | "mdown" | "mkd" => Some("Markdown"),
        "rs" => Some("Rust"),
        "json" | "jsonc" => Some("JSON"),
        "toml" => Some("TOML"),
        "yml" | "yaml" => Some("YAML"),
        "py" | "pyw" => Some("Python"),
        "js" | "mjs" | "cjs" => Some("JavaScript"),
        "ts" | "mts" | "cts" => Some("JavaScript"),
        "html" | "htm" => Some("HTML"),
        "css" => Some("CSS"),
        "xml" | "svg" | "xaml" | "csproj" => Some("XML"),
        "c" | "h" => Some("C"),
        "cpp" | "cc" | "cxx" | "hpp" | "hxx" => Some("C++"),
        "cs" => Some("C#"),
        "java" => Some("Java"),
        "go" => Some("Go"),
        "sql" => Some("SQL"),
        "sh" | "bash" | "zsh" => Some("Bourne Again Shell (bash)"),
        "bat" | "cmd" => Some("Batch File"),
        "rb" => Some("Ruby"),
        "php" => Some("PHP"),
        "lua" => Some("Lua"),
        "diff" | "patch" => Some("Diff"),
        "tex" => Some("LaTeX"),
        "makefile" | "mk" => Some("Makefile"),
        "bib" | "sty" | "cls" => Some("LaTeX"),
        "r" => Some("R"),
        "ps1" | "psm1" | "psd1" => Some("Bourne Again Shell (bash)"),
        "ini" | "cfg" | "conf" | "properties" => Some("Plain Text"),
        _ => None,
    };
    if let Some(name) = known {
        return name.to_owned();
    }
    if is_syntax_set_ready() { syntax_for_extension(ext).name.clone() } else { "Plain Text".to_owned() }
}

/// Resolves a syntax language name from a full file path or filename, handling extensionless names
/// (e.g. `Makefile`, `Dockerfile`, `.gitignore`, `.loreignore`) as well as extensions.
#[must_use]
pub fn fast_syntax_name_for_path(path: &str) -> String {
    let fname = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let lower = fname.to_ascii_lowercase();
    match lower.as_str() {
        "makefile" | "gnumakefile" => return "Makefile".to_owned(),
        "cargo.lock" => return "TOML".to_owned(),
        ".gitignore" | ".loreignore" | ".dockerignore" | ".env" | "license" | "notice" | "readme" => return "Plain Text".to_owned(),
        _ => {}
    }
    if let Some((_, ext)) = fname.rsplit_once('.') {
        return fast_syntax_name_for_extension(ext);
    }
    "Plain Text".to_owned()
}

/// Returns the shared lazily loaded `syntect` syntax set.
#[must_use]
pub fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// Resolves a `syntect` syntax definition for a file extension, falling back to plain text.
#[must_use]
pub fn syntax_for_extension(ext: &str) -> &'static SyntaxReference {
    let set = syntax_set();
    set.find_syntax_by_extension(ext).unwrap_or_else(|| set.find_syntax_plain_text())
}

/// Resolves a `syntect` syntax definition by display name, falling back to plain text.
#[must_use]
pub fn syntax_by_name(name: &str) -> &'static SyntaxReference {
    let set = syntax_set();
    set.find_syntax_by_name(name).unwrap_or_else(|| set.find_syntax_plain_text())
}

/// Returns sorted display names of all built-in syntax definitions (including built-in `Log`).
#[must_use]
pub fn available_languages() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = syntax_set().syntaxes().iter().map(|s| s.name.as_str()).collect();
    names.push(LOG_LANGUAGE_NAME);
    names.sort_unstable();
    names.dedup();
    names
}

#[derive(Clone)]
enum HighlighterBackend {
    Plain,
    Log,
    Syntect { syntax: &'static SyntaxReference, parse_state: ParseState, scope_stack: ScopeStack },
}

/// Stateful per-line syntax highlighter suitable for incremental viewport rendering and checkpointing.
#[derive(Clone)]
pub struct LineHighlighter {
    backend: HighlighterBackend,
}

impl LineHighlighter {
    /// Returns `true` when `self` and `other` hold identical parser and scope stacks, allowing
    /// incremental re-highlighting to converge and stop early after single-line edits.
    #[must_use]
    pub fn state_equals(&self, other: &Self) -> bool {
        match (&self.backend, &other.backend) {
            (HighlighterBackend::Plain, HighlighterBackend::Plain) | (HighlighterBackend::Log, HighlighterBackend::Log) => true,
            (
                HighlighterBackend::Syntect { syntax: s1, parse_state: p1, scope_stack: sc1 },
                HighlighterBackend::Syntect { syntax: s2, parse_state: p2, scope_stack: sc2 },
            ) => s1.name == s2.name && p1 == p2 && sc1 == sc2,
            _ => false,
        }
    }
    /// Creates a new highlighter positioned at the beginning of a document in `language_name`.
    #[must_use]
    pub fn new(language_name: &str) -> Self {
        if language_name == LOG_LANGUAGE_NAME {
            return Self { backend: HighlighterBackend::Log };
        }
        if language_name == "Plain Text" {
            return Self { backend: HighlighterBackend::Plain };
        }
        let syntax = syntax_by_name(language_name);
        if syntax.name == "Plain Text" {
            return Self { backend: HighlighterBackend::Plain };
        }
        Self { backend: HighlighterBackend::Syntect { syntax, parse_state: ParseState::new(syntax), scope_stack: ScopeStack::new() } }
    }

    /// Returns the resolved syntax display name.
    #[must_use]
    pub fn language_name(&self) -> &'static str {
        match &self.backend {
            HighlighterBackend::Plain => "Plain Text",
            HighlighterBackend::Log => LOG_LANGUAGE_NAME,
            HighlighterBackend::Syntect { syntax, .. } => syntax.name.as_str(),
        }
    }

    /// Highlights one line (with or without trailing `\n`) and advances internal parser state.
    pub fn highlight_line(&mut self, line: &str) -> Vec<HighlightSpan> {
        if line.is_empty() {
            return Vec::new();
        }
        match &mut self.backend {
            HighlighterBackend::Plain => vec![HighlightSpan { start: 0, end: line.len(), role: HighlightRole::Plain }],
            HighlighterBackend::Log => highlight_log_line(line),
            HighlighterBackend::Syntect { parse_state, scope_stack, .. } => {
                // `syntect` newline grammars expect a trailing `\n` to reset single-line comments properly.
                let mut owned = String::new();
                let input = if line.ends_with('\n') {
                    line
                } else {
                    owned.reserve(line.len() + 1);
                    owned.push_str(line);
                    owned.push('\n');
                    owned.as_str()
                };

                let Ok(ops) = parse_state.parse_line(input, syntax_set()) else {
                    return vec![HighlightSpan { start: 0, end: line.len(), role: HighlightRole::Plain }];
                };

                let mut spans: Vec<HighlightSpan> = Vec::new();
                let mut cursor = 0usize;
                let max_len = line.len();

                for (offset, op) in ops {
                    let clamped = offset.min(max_len);
                    if clamped > cursor {
                        let role = role_for_stack(scope_stack);
                        push_span(&mut spans, cursor, clamped, role);
                        cursor = clamped;
                    }
                    apply_op(scope_stack, &op);
                }

                if cursor < max_len {
                    let role = role_for_stack(scope_stack);
                    push_span(&mut spans, cursor, max_len, role);
                }

                spans
            }
        }
    }
}

fn apply_op(stack: &mut ScopeStack, op: &ScopeStackOp) {
    let _ = stack.apply(op);
}

fn push_span(spans: &mut Vec<HighlightSpan>, start: usize, end: usize, role: HighlightRole) {
    if start >= end {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.role == role
        && last.end == start
    {
        last.end = end;
        return;
    }
    spans.push(HighlightSpan { start, end, role });
}

fn role_for_stack(stack: &ScopeStack) -> HighlightRole {
    for scope in stack.as_slice().iter().rev() {
        if let Some(role) = role_for_scope(*scope) {
            return role;
        }
    }
    HighlightRole::Plain
}

fn role_for_scope(scope: Scope) -> Option<HighlightRole> {
    let name = scope.build_string();
    if name.starts_with("comment") {
        Some(HighlightRole::Comment)
    } else if name.starts_with("string") {
        Some(HighlightRole::String)
    } else if name.starts_with("markup.heading") {
        Some(HighlightRole::Heading)
    } else if name.starts_with("constant.numeric") || name.starts_with("constant.language") {
        Some(HighlightRole::Number)
    } else if name.starts_with("keyword.operator") {
        Some(HighlightRole::Operator)
    } else if name.starts_with("keyword") || name.starts_with("storage") {
        Some(HighlightRole::Keyword)
    } else if name.starts_with("entity.name.function") || name.starts_with("support.function") {
        Some(HighlightRole::Function)
    } else if name.starts_with("entity.name.type")
        || name.starts_with("entity.name.struct")
        || name.starts_with("entity.name.enum")
        || name.starts_with("entity.name.trait")
        || name.starts_with("support.type")
    {
        Some(HighlightRole::Type)
    } else if name.starts_with("entity.name.tag") {
        Some(HighlightRole::Keyword)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{HighlightRole, LineHighlighter, available_languages, syntax_for_extension};

    #[test]
    fn resolves_rust_and_fallback() {
        assert_eq!(syntax_for_extension("rs").name, "Rust");
        assert_eq!(syntax_for_extension("unknown_ext_xyz").name, "Plain Text");
        assert!(available_languages().contains(&"Rust"));
        assert!(available_languages().contains(&"Markdown"));
    }

    #[test]
    fn highlights_rust_line_into_semantic_roles() {
        let mut hl = LineHighlighter::new("Rust");
        let spans = hl.highlight_line("fn main() { let x = 42; // hi\n");
        assert!(spans.iter().any(|s| s.role == HighlightRole::Keyword));
        assert!(spans.iter().any(|s| s.role == HighlightRole::Function));
        assert!(spans.iter().any(|s| s.role == HighlightRole::Number));
        assert!(spans.iter().any(|s| s.role == HighlightRole::Comment));
    }
}
