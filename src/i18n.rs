use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Language {
    #[default]
    English,
    Romanian,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::Romanian];

    pub fn label(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Romanian => "Română",
        }
    }

    pub fn short_code(self) -> &'static str {
        match self {
            Self::English => "EN",
            Self::Romanian => "RO",
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::English => 0,
            Self::Romanian => 1,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Romanian,
            _ => Self::English,
        }
    }
}

static ACTIVE_LANGUAGE: AtomicU8 = AtomicU8::new(0);

#[inline]
pub fn current_language() -> Language {
    Language::from_u8(ACTIVE_LANGUAGE.load(Ordering::Relaxed))
}

#[inline]
pub fn set_language(lang: Language) {
    ACTIVE_LANGUAGE.store(lang.to_u8(), Ordering::Relaxed);
}

#[inline]
pub fn is_ro() -> bool {
    current_language() == Language::Romanian
}

/// Zero-allocation bilingual string selector (`en` default, `ro` when Romanian is active).
#[inline]
pub fn tr<'a>(en: &'a str, ro: &'a str) -> &'a str {
    if is_ro() {
        ro
    } else {
        en
    }
}

/// Zero-allocation bilingual singular/plural string selector.
/// Uses `one` for `count == 1` and `many` for all other counts (`0`, `2`, `3`, ...).
#[inline]
pub fn tr_plural<'a>(
    count: usize,
    en_one: &'a str,
    en_many: &'a str,
    ro_one: &'a str,
    ro_many: &'a str,
) -> &'a str {
    if is_ro() {
        if count == 1 {
            ro_one
        } else {
            ro_many
        }
    } else if count == 1 {
        en_one
    } else {
        en_many
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_language_is_english_and_switches_cleanly() {
        set_language(Language::default());
        assert_eq!(current_language(), Language::English);
        assert_eq!(tr("Fans", "Ventilatoare"), "Fans");

        set_language(Language::Romanian);
        assert_eq!(current_language(), Language::Romanian);
        assert_eq!(tr("Fans", "Ventilatoare"), "Ventilatoare");

        // Restore English default so parallel tests see clean default
        set_language(Language::English);
    }

    #[test]
    fn tr_plural_selects_singular_and_plural_in_both_languages() {
        set_language(Language::English);
        assert_eq!(
            tr_plural(0, "profile", "profiles", "profil", "profiluri"),
            "profiles"
        );
        assert_eq!(
            tr_plural(1, "profile", "profiles", "profil", "profiluri"),
            "profile"
        );
        assert_eq!(
            tr_plural(2, "profile", "profiles", "profil", "profiluri"),
            "profiles"
        );

        set_language(Language::Romanian);
        assert_eq!(
            tr_plural(0, "profile", "profiles", "profil", "profiluri"),
            "profiluri"
        );
        assert_eq!(
            tr_plural(1, "profile", "profiles", "profil", "profiluri"),
            "profil"
        );
        assert_eq!(
            tr_plural(2, "profile", "profiles", "profil", "profiluri"),
            "profiluri"
        );

        set_language(Language::English);
    }
}
