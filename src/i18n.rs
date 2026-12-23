//! The app's two languages. Texts live next to the code that uses them as `l("Türkçe", "English")`
//! or `t!("{n} öğe", "{n} items")`, so a screen reads in both languages at once.

use std::sync::atomic::{AtomicBool, Ordering};

use objc2_foundation::NSLocale;

use crate::settings;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Language {
    /// Follow the Mac's preferred language: Turkish if it's Turkish, English otherwise.
    Auto,
    Turkish,
    English,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::Auto, Language::Turkish, Language::English];

    pub fn key(self) -> &'static str {
        match self {
            Language::Auto => "auto",
            Language::Turkish => "tr",
            Language::English => "en",
        }
    }

    pub fn from_key(key: &str) -> Language {
        match key {
            "tr" => Language::Turkish,
            "en" => Language::English,
            _ => Language::Auto,
        }
    }

    /// Always shown in its own language so it can be found from either one.
    pub fn title(self) -> &'static str {
        match self {
            Language::Auto => l("Otomatik (sistem dili)", "Automatic (system language)"),
            Language::Turkish => "Türkçe",
            Language::English => "English",
        }
    }
}

static ENGLISH: AtomicBool = AtomicBool::new(false);

/// Reads the saved choice; call at launch and whenever the setting changes.
pub fn apply(language: Language) {
    let english = match language {
        Language::Turkish => false,
        Language::English => true,
        Language::Auto => {
            let first = NSLocale::preferredLanguages().firstObject().map(|s| s.to_string());
            !first.unwrap_or_else(|| "en".into()).starts_with("tr")
        }
    };
    ENGLISH.store(english, Ordering::Relaxed);
}

/// macOS's own texts in the app (menu items it adds, file panels) follow this setting, which it reads at launch.
const SYSTEM_TEXTS: &str = "AppleLanguages";

pub fn saved() -> Language {
    Language::from_key(&settings::string(settings::LANGUAGE).unwrap_or_default())
}

pub fn load() {
    let language = saved();
    if language != Language::Auto {
        settings::set_strings(SYSTEM_TEXTS, &[language.key().into()]);
    }
    apply(language);
}

/// Saves a choice and switches to it.
pub fn choose(language: Language) {
    settings::set_string(settings::LANGUAGE, language.key());
    if language == Language::Auto {
        settings::remove(SYSTEM_TEXTS);
    }
    apply(language);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

#[cfg(test)]
pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::Relaxed);
}

/// Picks the Turkish or English text for the current language.
pub fn l(tr: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { tr }
}

/// `format!` in the current language: `t!("{n} öğe", "{n} items")`.
#[macro_export]
macro_rules! t {
    ($tr:literal, $en:literal) => {
        if $crate::i18n::english() { format!($en) } else { format!($tr) }
    };
}

/// A text stored in data that must follow a language change made after it was created.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Text {
    pub tr: &'static str,
    pub en: &'static str,
}

impl Text {
    pub const fn new(tr: &'static str, en: &'static str) -> Text {
        Text { tr, en }
    }

    pub fn get(&self) -> &'static str {
        l(self.tr, self.en)
    }
}
