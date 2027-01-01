// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! The few words that the service shows itself, while there is no window.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

const TURKISH: u16 = 0x1f;

type Table = HashMap<String, String>;

#[derive(Clone, Copy)]
pub struct Words {
    table: &'static Table,
    comma: bool,
}

impl Words {
    /// In the language that was chosen in the window, or else in that of Windows.
    pub fn of(folder: &Path) -> Self {
        let chosen = std::fs::read(folder.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|settings| Some(settings["language"].as_str()?.to_owned()))
            .filter(|language| !language.is_empty());
        let turkish = match chosen {
            Some(language) => language.to_ascii_lowercase().starts_with("tr"),
            // SAFETY: a call without arguments. The lower ten bits are the language.
            None => (unsafe { GetUserDefaultUILanguage() } & 0x3ff) == TURKISH,
        };
        Self::new(turkish)
    }

    fn new(turkish: bool) -> Self {
        static TABLES: [OnceLock<Table>; 2] = [OnceLock::new(), OnceLock::new()];
        let text = if turkish {
            include_str!("../texts/tr.json")
        } else {
            include_str!("../texts/en.json")
        };
        let read = || serde_json::from_str(text).expect("the texts are valid");
        Self { table: TABLES[usize::from(turkish)].get_or_init(read), comma: turkish }
    }

    pub fn get(&self, key: &str) -> &'static str {
        &self.table[key]
    }

    /// Puts values into the places that carry their names.
    pub fn with(&self, key: &str, values: &[(&str, &str)]) -> String {
        values.iter().fold(self.get(key).to_owned(), |text, (name, value)| {
            text.replace(&format!("{{{name}}}"), value)
        })
    }

    /// Decimal units, like in the window.
    pub fn size(&self, bytes: u64) -> String {
        let (mut value, mut unit) = (bytes as f64 / 1000.0, 0);
        while value >= 999.95 && unit < 3 {
            value /= 1000.0;
            unit += 1;
        }
        let number = if unit == 0 { format!("{value:.0}") } else { format!("{value:.1}") };
        let number = if self.comma { number.replace('.', ",") } else { number };
        format!("{number} {}", ["KB", "MB", "GB", "TB"][unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_languages_have_the_same_texts() {
        let (turkish, english) = (Words::new(true), Words::new(false));
        let keys = |words: &Words| {
            let mut keys: Vec<_> = words.table.keys().cloned().collect();
            keys.sort();
            keys
        };
        assert_eq!(keys(&turkish), keys(&english));
        assert_eq!(turkish.size(12_345_678), "12,3 MB");
        assert_eq!(english.with("tip-waiting", &[("n", "2")]), "Downloads waiting: 2");
    }

    #[test]
    fn follows_the_choice_in_the_window() {
        let folder = std::env::temp_dir().join(format!("dm-words-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (language, expected) in [("tr-TR", "Tümünü duraklat"), ("en-US", "Pause all")] {
            let settings = format!(r#"{{"language":"{language}"}}"#);
            std::fs::write(folder.join("settings.json"), settings).unwrap();
            assert_eq!(Words::of(&folder).get("pause"), expected);
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
