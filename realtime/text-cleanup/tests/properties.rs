use text_cleanup::{clean, Config, ProfanityMode};

fn configs() -> Vec<Config> {
    let modes = [None, Some(ProfanityMode::Remove), Some(ProfanityMode::Mask)];
    [false, true]
        .iter()
        .flat_map(|&fillers| modes.map(|profanity| Config { fillers, profanity }))
        .collect()
}

/// A small deterministic generator (xorshift).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

const PIECES: &[&str] = &[
    "э",
    "Эм",
    "мм",
    "ну",
    "Ну",
    "вот",
    "короче",
    "типа",
    "как",
    "бы",
    "это",
    "самое",
    "значит",
    "слушай",
    "в",
    "общем",
    "так",
    "сказать",
    "я",
    "Я",
    "он",
    "что",
    "если",
    "блядь",
    "Сука",
    "на",
    "хуй",
    "буква",
    "пять",
    "5",
    "http://a.ru/ну",
    "x",
    "🙂",
    "\u{301}",
];
const SEPARATORS: &[&str] = &[
    " ", " ", " ", ", ", ", ", ". ", "? ", "! ", "… ", "\n", " — ", " «", "» ", "(", ") ", "-", "",
    ": ", "...", "\r\n",
];

fn check(input: &str) {
    for config in configs() {
        let once = clean(input, &config);
        assert_eq!(clean(&once, &config), once, "{input:?} {config:?}");
        if config == Config::default() {
            assert_eq!(once, input);
        }
    }
}

#[test]
fn random_dictation_is_idempotent() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..20_000 {
        let mut text = String::new();
        for _ in 0..rng.below(14) {
            text.push_str(SEPARATORS[rng.below(SEPARATORS.len())]);
            text.push_str(PIECES[rng.below(PIECES.len())]);
        }
        text.push_str(SEPARATORS[rng.below(SEPARATORS.len())]);
        check(&text);
    }
}

#[test]
fn arbitrary_unicode_never_panics() {
    let mut rng = Rng(42);
    for _ in 0..20_000 {
        let text: String = (0..rng.below(40))
            .filter_map(|_| {
                let range = [0x80, 0x500, 0x3000, 0x11_0000][rng.below(4)];
                char::from_u32(rng.below(range) as u32)
            })
            .collect();
        check(&text);
    }
}

#[test]
fn disabled_switches_change_nothing() {
    let input = "  Ну,  э, блядь ,, я я .\r\n\t";
    assert_eq!(clean(input, &Config::default()), input);
}

#[test]
fn untouched_text_is_byte_identical() {
    let input = "  Встреча в 15.30 —  см.\thttps://ya.ru/?q=ну ,\r\n\"Latin\" 🙂  ";
    for config in configs() {
        assert_eq!(clean(input, &config), input);
    }
}
