# text-cleanup

Cleans dictated Russian text. Pure Rust, std only, no I/O.

```rust
use text_cleanup::{clean, Config, ProfanityMode};

let config = Config { fillers: true, profanity: Some(ProfanityMode::Remove) };
assert_eq!(clean("Ну, э, я я согласен.", &config), "Я согласен.");
```

`Config::default()` has both switches off and returns the input unchanged.

## Streaming

Keep the raw text of all finals and call `clean` on the whole string each time
(for a preview, on `raw_finals + partial`). Do not clean pieces one by one and do
not feed output back in. The new result may differ from the previous one before
its end, so the caller must be able to replace text it already typed. It costs
about 0.1-0.2 ms per 1000 characters.

## Rules

A word is checked only if its chunk is Cyrillic letters and hyphens plus outer
punctuation; URLs, numbers and Latin are never touched. "Set off" means a comma,
dash, colon or sentence border on both sides.

- `э`, `ээ`, `мм`, `э-э` go, except as letter names or millimetres. A lone `эм`
  also needs punctuation next to it ("эм пять" is M5).
- `ну`, `вот`, `короче`, `типа` go when set off, with exceptions for expressions.
- `как бы`, `это самое`, `так сказать`, `так скажем`, `в общем`,
  `короче говоря` go when set off.
- `значит` goes only when set off next to another filler.
- `слушай` goes only when it opens a sentence and a comma follows.
- Nothing quoted or bracketed by itself is removed.
- Repeats are collapsed only for a fixed list of pronouns, prepositions and
  conjunctions, with no punctuation between them.
- Profanity is matched by stems after known prefixes. `хер`, `говно`, `жопа`,
  `шлюха` and euphemisms are not treated as obscene.

## Checks

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run --release --example bench
```
