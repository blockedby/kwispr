//! The phrase the stage types: what is said, and what the current settings
//! leave of it, worked out by the real cleaner.

use text_cleanup::clean;

use crate::config::{Config, Profanity};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub said: String,
    /// How it comes out; `None` if it is dropped.
    pub pasted: Option<String>,
}

pub fn phrase(profanity: Profanity) -> &'static str {
    // Without the mat setting there is nothing for it to do in the sample.
    match profanity {
        Profanity::Off => "Ну, короче, собери отчёт к пятнице.",
        _ => "Ну, короче, собери, сука, отчёт к пятнице.",
    }
}

/// Letters only, so that capitals and punctuation do not matter.
fn letters(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric() || *c == '*')
        .flat_map(char::to_lowercase)
        .collect()
}

fn same(said: &str, pasted: &str) -> bool {
    let (said, pasted) = (letters(said), letters(pasted));
    // A masked word keeps its first letter and its length.
    said == pasted
        || pasted.contains('*')
            && said.chars().count() == pasted.chars().count()
            && said.chars().next() == pasted.chars().next()
}

pub fn words(config: &Config) -> Vec<Word> {
    let phrase = phrase(config.profanity);
    let cleaned = clean(phrase, &config.cleanup());
    let mut cleaned = cleaned.split_whitespace().peekable();
    phrase
        .split_whitespace()
        .map(|said| Word {
            said: said.into(),
            pasted: cleaned
                .next_if(|pasted| same(said, pasted))
                .map(str::to_string),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pasted(fillers: bool, profanity: Profanity) -> String {
        let config = Config {
            fillers,
            profanity,
            ..Config::default()
        };
        let words = words(&config);
        let pasted: Vec<_> = words.iter().filter_map(|w| w.pasted.clone()).collect();
        // Every word the cleaner keeps is matched to one that was said.
        let whole = clean(phrase(profanity), &config.cleanup());
        assert_eq!(pasted.join(" "), whole);
        whole
    }

    #[test]
    fn the_sample_shows_each_setting() {
        assert_eq!(pasted(true, Profanity::Off), "Собери отчёт к пятнице.");
        assert_eq!(
            pasted(false, Profanity::Off),
            "Ну, короче, собери отчёт к пятнице."
        );
        assert!(pasted(true, Profanity::Mask).contains("с***"));
        assert!(!pasted(true, Profanity::Remove).contains("сука"));
    }
}
