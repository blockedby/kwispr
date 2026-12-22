//! Cleans dictated Russian text: removes filler words and obscene words.
//!
//! Pure functions, std only, no I/O.
//!
//! # Streaming contract
//!
//! The recognizer delivers consecutive finals. Keep the **raw** text of all of
//! them (joined exactly as you would have typed it) and call [`clean`] on the
//! whole accumulated string each time; for a preview, call it on
//! `raw_finals + partial`. Never feed cleaned output back as the prefix of the
//! next call, and never clean pieces separately: rules look across piece
//! borders (commas, sentence starts, repeats).
//!
//! The result for a longer input is not necessarily an extension of the result
//! for a shorter one (a comma or a trailing filler can change), so the caller
//! has to be able to replace the text it already typed.

mod fillers;
mod profanity;
mod terms;
mod text;

pub use profanity::is_profane;
pub use terms::{Terms, UserTerm};

/// What to do with an obscene word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProfanityMode {
    /// Delete the word and repair spacing and punctuation.
    #[default]
    Remove,
    /// Keep the first letter and replace the rest with `*`.
    Mask,
}

/// The two independent switches. `Config::default()` has both off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub fillers: bool,
    pub profanity: Option<ProfanityMode>,
}

/// Cleans `text`. With both switches off the result equals the input.
///
/// Idempotent for a given `config`.
pub fn clean(text: &str, config: &Config) -> String {
    let mut current = text.to_owned();
    // A removal can expose another match ("я э я"), so run to a fixed point.
    // Each changing pass deletes or masks at least one word, so this ends.
    loop {
        let next = pass(&current, config);
        if next == current {
            return current;
        }
        current = next;
    }
}

fn pass(input: &str, config: &Config) -> String {
    let mut doc = text::parse(input);
    let mut changed = false;
    // Fillers go first: they read the commas around obscene words.
    if config.fillers {
        let marks = fillers::removals(&doc.tokens);
        changed |= doc.remove(&marks);
    }
    match config.profanity {
        Some(ProfanityMode::Remove) => {
            let marks = profanity::removals(&doc.tokens);
            changed |= doc.remove(&marks);
        }
        Some(ProfanityMode::Mask) => changed |= profanity::mask(&mut doc.tokens),
        None => {}
    }
    if changed {
        doc.render()
    } else {
        input.to_owned()
    }
}
