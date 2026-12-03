//! Reusable `craft-i18n` English/Chinese language preference and zero-allocation lookup wrapper.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use craft_i18n::{Embedded, I18n, Lang};

/// User-selected interface language preference persisted in `config.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguagePref {
    #[default]
    System,
    En,
    Zh,
}

impl LanguagePref {
    #[must_use]
    pub const fn as_code(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::En => "en",
            Self::Zh => "zh",
        }
    }

    #[must_use]
    pub fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_lowercase().as_str() {
            "en" | "en-us" | "en-gb" | "english" => Self::En,
            "zh" | "zh-cn" | "zh-hans" | "chinese" => Self::Zh,
            _ => Self::System,
        }
    }

    const fn to_u8(self) -> u8 {
        match self {
            Self::System => 0,
            Self::En => 1,
            Self::Zh => 2,
        }
    }

    const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::En,
            2 => Self::Zh,
            _ => Self::System,
        }
    }
}

/// Process-global catalog holder encapsulating `OnceLock<I18n>` + atomic [`LanguagePref`].
///
/// Each application instantiates one `static I18N: I18nCatalog = I18nCatalog::new(EMBEDDED);`.
pub struct I18nCatalog {
    embedded: &'static Embedded,
    catalog: OnceLock<I18n>,
    active_pref: AtomicU8,
}

impl I18nCatalog {
    #[must_use]
    pub const fn new(embedded: &'static Embedded) -> Self {
        Self { embedded, catalog: OnceLock::new(), active_pref: AtomicU8::new(0) }
    }

    #[must_use]
    pub fn catalog(&self) -> &I18n {
        self.catalog.get_or_init(|| {
            let (i18n, _problems) = I18n::new(self.embedded, &["zh"]);
            i18n
        })
    }

    pub fn set_language_pref(&self, pref: LanguagePref) {
        self.active_pref.store(pref.to_u8(), Ordering::Relaxed);
    }

    #[must_use]
    pub fn language_pref(&self) -> LanguagePref {
        LanguagePref::from_u8(self.active_pref.load(Ordering::Relaxed))
    }

    #[must_use]
    pub fn active_lang(&self) -> Lang {
        let i18n = self.catalog();
        match self.language_pref() {
            LanguagePref::System => i18n.system_lang(),
            LanguagePref::En => Lang::EN,
            LanguagePref::Zh => i18n.from_code("zh").unwrap_or(Lang::EN),
        }
    }

    #[must_use]
    pub fn active_code(&self) -> &str {
        self.catalog().code(self.active_lang())
    }

    /// Translates a static English string into the active language without allocation.
    #[must_use]
    pub fn tr(&'static self, source: &'static str) -> &'static str {
        self.catalog().t(self.active_lang(), source)
    }

    /// Translates a borrowed string into the active language.
    #[must_use]
    pub fn tr_str<'a>(&'a self, source: &'a str) -> &'a str {
        self.catalog().t(self.active_lang(), source)
    }

    /// Translates `source` and interpolates `{key}` placeholders.
    #[must_use]
    pub fn tr_fmt(&self, source: &str, args: &[(&str, &str)]) -> String {
        let mut out = self.catalog().t(self.active_lang(), source).to_owned();
        for (key, val) in args {
            out = out.replace(&format!("{{{key}}}"), val);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_EMBEDDED: &Embedded = &[("zh", "", "\tOpen\t打开\n\tHello {name}\t你好 {name}\n")];
    static TEST_I18N: I18nCatalog = I18nCatalog::new(TEST_EMBEDDED);

    #[test]
    fn switches_language_and_interpolates_placeholders() {
        TEST_I18N.set_language_pref(LanguagePref::En);
        assert_eq!(TEST_I18N.tr("Open"), "Open");
        TEST_I18N.set_language_pref(LanguagePref::Zh);
        assert_eq!(TEST_I18N.tr("Open"), "打开");
        assert_eq!(TEST_I18N.tr_fmt("Hello {name}", &[("name", "Craft")]), "你好 Craft");
    }
}
