# text-cleanup

Cleans dictated Russian text and writes spoken developer terms in Latin. Pure
Rust, std only, no I/O.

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

## Developer terms

```rust
use text_cleanup::{clean, Config, Terms, UserTerm};

let terms = Terms::with_user(&[UserTerm {
    written: "Vercel".into(),
    heard: vec!["версель".into(), "весел".into()],
}]);
let text = terms.apply(&clean("Открой пул реквест на весел.", &Config::default()));
assert_eq!(text, "Открой pull request на Vercel.");
```

`Terms::builtin()`, `with_user` (builtin and the user's, the user's win) and
`user_only`. Building takes about 1 ms; cloning is cheap. `apply` takes about
0.1 ms per 1000 characters.

**Order:** `terms.apply(&clean(raw, &config))`, over the whole accumulated text,
like `clean` itself. `clean` reads Cyrillic words only, so it must see the text
before terms become Latin. One known overlap: with fillers on, `clean` takes an
"эм" that stands next to punctuation for a filler ("эл эл эм," loses it).

### Matching

- Whole words, any case, ё=е. Parts of a term may be joined or separated by
  spaces or a hyphen, not by punctuation or a line break. Longest match wins.
- Case endings are recognised and dropped ("на бэкенде" -> "на backend"). A
  plural becomes an English plural ("пул реквестов" -> "pull requests"); names
  have none.
- Names keep their capitals. Common terms are lower-case, capitalised at the
  start of a text, line or sentence.
- Latin text is left alone, except that known names get their capitals back.
  URLs, paths, addresses, code-like chunks, `backticked` spans, quoted single
  words and names next to another lower-case Latin word are not touched.
- A user's `written` is used verbatim, without a plural. Listed forms also match
  with case endings, except ordinary words such as "весел" or "кот", which match
  only as listed.

### Not converted on purpose

- Verbs and derived words: задеплой, деплоить, запушь, смержи, мержи, коммитить,
  отревьюить, бэкендер, деплойный, пайтоновский.
- Words Russian developers write in Cyrillic: релиз, токен, терминал, кэш,
  агент, сервер, клиент, модуль, тест, лог, баг, фикс, фича, ветка, код, сборка,
  миграция, репозиторий, контейнер, кластер, скрипт, интерфейс, конфиг, плагин,
  пакет, запрос, прод, хук, ревью, монга.
- Real words with another meaning, alone: весел, комет, мень, редис, кот, пром,
  ай, "и шью", "докеры" (dockworkers), монго, гит, клод, клауд, кодекс, курсор, драфт, бранч,
  мейн, стейт, куки, корс, сквош, флаг, джейсон, вайт, энтропик, пиар.

"деплой войск" (сил, десанта) stays too.

Many of the last group convert inside a phrase: "индекс в монго", "редис кэш",
"гит репозиторий", "в мейн", "клод код", "курсор агент". Add a user entry to
convert one everywhere.

### Guessed forms

With `heard` empty, spoken forms are guessed from the spelling, and acronyms are
read letter by letter. It is a rough aid: for 133 of 193 builtin terms (69%) one
guess equals a hand-written form, and 19 of 30 further product names got the
expected form (not Notion, Cursor, Prisma, Vite, Qwen, Pinecone). Names with
digits or non-Latin letters and guesses under four letters are skipped.

A guess found among ordinary Russian words is dropped, so "Cursor" or "Clerk"
never captures "курсор" or "клерк". The words are a Bloom filter,
`src/terms/common-words.bloom` (105 KB), made by
`scripts/common-words-filter.py` from [Tatoeba](https://tatoeba.org) sentences
(CC BY 2.0 FR; see `common-words.NOTICE` beside it). This is not a guarantee for rare words: of guesses for 3000
random English words, 374 of 554 000 were in a 1.5 million word-form list.

## Checks

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run --release --example bench
echo "открой пул реквест" | cargo run --release --example terms
```
