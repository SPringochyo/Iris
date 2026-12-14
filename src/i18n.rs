//! Minimal bilingual UI strings for the application.
//!
//! Document content is never translated. Only the chrome, dialogs, actions and
//! status labels use these helpers, so the selected language can change at
//! runtime without reloading documents.

use std::cell::Cell;

use serde::{Deserialize, Serialize};

thread_local! {
    static CURRENT: Cell<Language> = const { Cell::new(Language::Ru) };
}

/// Installs the current interface language for this thread.
pub fn set_lang(lang: Language) {
    CURRENT.with(|value| value.set(lang));
}

/// Returns the current interface language.
pub fn current() -> Language {
    CURRENT.with(Cell::get)
}

/// Returns the localized variant using the current interface language.
pub fn tr(ru: &'static str, en: &'static str) -> &'static str {
    current().pick(ru, en)
}

/// Interface language selected in global settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    /// Russian interface.
    #[default]
    Ru,
    /// English interface.
    En,
}

impl Language {
    /// Languages offered by the settings dialog.
    pub const ALL: [Language; 2] = [Language::Ru, Language::En];

    /// Returns the Russian or English variant.
    pub fn pick<'a>(self, ru: &'a str, en: &'a str) -> &'a str {
        match self {
            Language::Ru => ru,
            Language::En => en,
        }
    }

    /// Two-letter tag used in preferences and debugging.
    pub fn tag(self) -> &'static str {
        match self {
            Language::Ru => "ru",
            Language::En => "en",
        }
    }

    /// Native name shown in the language selector.
    pub fn label(self) -> &'static str {
        match self {
            Language::Ru => "Русский",
            Language::En => "English",
        }
    }

    /// Plural helper for a noun with Russian forms and English singular/plural.
    ///
    /// `few` is used for Russian counts ending in 2-4 (excluding 12-14).
    pub fn count(
        self,
        count: usize,
        one: &'static str,
        few: &'static str,
        many: &'static str,
        en_one: &'static str,
        en_many: &'static str,
    ) -> String {
        match self {
            Language::Ru => {
                let tail = count % 100;
                let last = count % 10;
                let noun = if (11..=14).contains(&tail) {
                    many
                } else if last == 1 {
                    one
                } else if (2..=4).contains(&last) {
                    few
                } else {
                    many
                };
                format!("{count} {noun}")
            }
            Language::En => format!("{count} {}", if count == 1 { en_one } else { en_many }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_switch_changes_tr() {
        set_lang(Language::Ru);
        assert_eq!(tr("Книга", "Book"), "Книга");
        set_lang(Language::En);
        assert_eq!(tr("Книга", "Book"), "Book");
        set_lang(Language::Ru);
    }
}
