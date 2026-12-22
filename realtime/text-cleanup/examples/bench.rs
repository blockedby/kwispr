//! `cargo run --release --example bench`: time to process a 1000-character text.

use std::hint::black_box;
use std::time::Instant;
use text_cleanup::{clean, Config, ProfanityMode, Terms};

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

    let start = Instant::now();
    let terms = Terms::builtin();
    println!("terms build: {:?}", start.elapsed());
    let dense = "Открой пул реквест, деплой на бэкенде упал, проверь гитхаб экшенс и github. ";
    for (name, unit) in [("terms", dense), ("no terms", plain)] {
        let text: String = unit.chars().cycle().take(1000).collect();
        let runs = 2000;
        let start = Instant::now();
        for _ in 0..runs {
            black_box(terms.apply(black_box(&text)));
        }
        println!("{name}: {:?} per 1000 chars", start.elapsed() / runs);
    }
}
