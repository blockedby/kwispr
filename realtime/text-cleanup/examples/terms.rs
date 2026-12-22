//! Converts lines of stdin. `--forms` lists the builtin spoken forms,
//! `--guess` the spoken forms guessed for each name read from stdin.
use std::io::{BufRead, Write};
use text_cleanup::{Terms, UserTerm};

fn main() -> std::io::Result<()> {
    let terms = Terms::builtin();
    let mut out = std::io::stdout().lock();
    if std::env::args().any(|a| a == "--forms") {
        for (form, written) in terms.forms() {
            writeln!(out, "{form}\t{written}")?;
        }
        return Ok(());
    }
    let guess = std::env::args().any(|a| a == "--guess");
    for line in std::io::stdin().lock().lines() {
        if guess {
            let term = UserTerm {
                written: line?,
                heard: Vec::new(),
            };
            for (form, written) in Terms::user_only(std::slice::from_ref(&term)).forms() {
                writeln!(out, "{written}\t{form}")?;
            }
            continue;
        }
        writeln!(out, "{}", terms.apply(&line?))?;
    }
    Ok(())
}
