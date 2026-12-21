//! `cargo run --release --example bench`: time to clean a 1000-character text.

use std::hint::black_box;
use std::time::Instant;
use text_cleanup::{clean, Config, ProfanityMode};

fn main() {
    let config = Config {
        fillers: true,
        profanity: Some(ProfanityMode::Remove),
    };
    let dirty = "Ну, э, я я думаю, что, короче, это самое важное, блядь, для команды. ";
    let plain = "Завтра в 15.30 команда обсуждает, что потребление мандаринов растёт. ";
    for (name, unit) in [("dirty", dirty), ("clean", plain)] {
        let text: String = unit.chars().cycle().take(1000).collect();
        let runs = 2000;
        let start = Instant::now();
        for _ in 0..runs {
            black_box(clean(black_box(&text), &config));
        }
        println!("{name}: {:?} per 1000 chars", start.elapsed() / runs);
    }
}
