use text_cleanup::{clean, Config, ProfanityMode, Terms, UserTerm};

const CONVERTED: &[(&str, &str)] = &[
    (
        "докер упал, в докере пусто, нет докера",
        "Docker упал, в Docker пусто, нет Docker",
    ),
    ("линтеры и лентер ругается", "Linters и linter ругается"),
    ("добавь индекс в монго", "добавь индекс в MongoDB"),
    (
        "коллекция монго и монго атлас",
        "коллекция MongoDB и MongoDB атлас",
    ),
    ("напиши в слак, нет слэка", "напиши в Slack, нет Slack"),
    ("страница в ноушене", "страница в Notion"),
    ("обнови присму", "обнови Prisma"),
    ("модель квен", "модель Qwen"),
    ("поправь вит конфиг", "поправь Vite конфиг"),
    (
        "в курсоре IDE и курсор агент",
        "в Cursor IDE и Cursor агент",
    ),
    ("деплой войсковой части", "Deploy войсковой части"),
    ("открой пул реквест", "открой pull request"),
    (
        "Открой пулл реквест и посмотри.",
        "Открой pull request и посмотри.",
    ),
    ("открой пул-реквест", "открой pull request"),
    ("открой пулреквест", "открой pull request"),
    ("ОТКРОЙ ПУЛ РЕКВЕСТ", "ОТКРОЙ pull request"),
    ("пул реквеста нет", "Pull request нет"),
    ("обсудим в пул реквесте", "обсудим в pull request"),
    ("все пул реквесты готовы", "все pull requests готовы"),
    ("пять пул реквестов", "пять pull requests"),
    ("пул и квест открыт", "Pull request открыт"),
    ("пул. Реквест отклонён", "пул. Request отклонён"),
    ("пул, реквест\nпул\nреквест", "пул, request\nпул\nRequest"),
    (
        "пиши джест тесты в джанго проект",
        "пиши Jest тесты в Django проект",
    ),
    (
        "куки файлы и стриминг режим",
        "Cookie файлы и streaming режим",
    ),
    ("мерж реквест висит", "Merge request висит"),
    ("нужен код ревью.", "нужен code review."),
    ("запроси код-ревью", "запроси code review"),
    ("после деплоя всё упало", "после deploy всё упало"),
    ("ошибка на бэкенде", "ошибка на backend"),
    ("фронт-энд и бэк энд", "Frontend и backend"),
    ("сделай коммит. коммит готов", "сделай commit. Commit готов"),
    ("два коммита, много коммитов", "два commit, много commits"),
    ("сделай ребейз на мейн", "сделай rebase на main"),
    ("создай новый ворктри", "создай новый worktree"),
    (
        "перед мердж прогони тесты в си ай",
        "перед merge прогони тесты в CI",
    ),
    ("залей в фича бранч", "залей в feature branch"),
    (
        "напиши юнит тест на эндпоинт",
        "напиши unit test на endpoint",
    ),
    ("напиши Unit тест", "напиши Unit test"),
    ("feature бранч готов", "feature branch готов"),
    ("пайплайн упал, линтер упал", "Pipeline упал, linter упал"),
    ("запусти линтер", "запусти linter"),
    ("подними докер компоуз", "подними Docker Compose"),
    ("пересобери докер образ", "пересобери Docker образ"),
    ("деплой на версел прошёл", "Deploy на Vercel прошёл"),
    ("залей на гитхаб", "залей на GitHub"),
    ("настрой гитхаб экшенс", "настрой GitHub Actions"),
    ("настрой GitHub экшенс", "настрой GitHub Actions"),
    ("сделай гит пуш", "сделай git push"),
    ("в гит репозитории", "в git репозитории"),
    ("запросы в редис кэш", "запросы в Redis кэш"),
    ("миграция для постгреса", "миграция для Postgres"),
    ("поды в кубернетесе", "поды в Kubernetes"),
    ("этот реакт-компонент", "этот React-компонент"),
    ("перепиши на тайпскрипт", "перепиши на TypeScript"),
    ("сервер на нод джей эс", "сервер на Node.js"),
    ("вызови апи", "вызови API"),
    ("наш эй пи ай лежит", "наш API лежит"),
    ("сгенерируй эс ди кей", "сгенерируй SDK"),
    ("схема опен эй пи ай", "схема OpenAPI"),
    ("добавь в ридми", "добавь в README"),
    ("тут рейс кондишн", "тут race condition"),
    ("поставь брейкпоинт тут", "поставь breakpoint тут"),
    ("обнови локальный стейт", "обнови локальный state"),
    ("отправь промпт", "отправь prompt"),
    ("посчитай эмбеддинги", "посчитай embeddings"),
    ("подключи эм си пи", "подключи MCP"),
    ("открой клод код", "открой Claude Code"),
    ("ключ опен эй ай", "ключ OpenAI"),
    ("эндпо\u{438}нт, эндпойнт!", "Endpoint, endpoint!"),
    (
        "«Деплой прошёл», — сказал он.",
        "«Deploy прошёл», — сказал он.",
    ),
    ("Готово.\nдеплой прошёл", "Готово.\nDeploy прошёл"),
    ("Это — деплой", "Это — deploy"),
    ("— Деплой?  — Да…  бэкенд!", "— Deploy?  — Да…  Backend!"),
    ("залей на github и Vercel", "залей на GitHub и Vercel"),
    ("sql-команды и json-файл", "SQL-команды и JSON-файл"),
    ("наш api и ci", "наш API и CI"),
];

const UNCHANGED: &[&str] = &[
    "",
    "   ",
    "он был весел и пьян",
    "летит комет хвост",
    "это мень, рыба",
    "купи редис и лук",
    "и шью, и вяжу",
    "кот спит на диване",
    "пром и ай",
    "Ай, больно!",
    "эй, ай да молодец",
    "Докеры объявили забастовку, нет докеров",
    "это был гит на треке",
    "клод моне писал кувшинки",
    "налоговый кодекс",
    "курсор мигает",
    "драфт новичков лиги",
    "джейсон стэтхэм снялся в кино",
    "на реке мейн стоит франкфурт",
    "у них мейн-кун",
    "мне нравится Эмпайр Стейт Билдинг",
    "он взял брейк-пойнт на подаче",
    "мой ай ди и пароль",
    "релиз, токен, терминал, кэш, агент и сервер",
    "задеплой, запушь и смержи",
    "мержи ветку сам",
    "деплой это на прод",
    "не деплой в пятницу",
    "запуш ветку",
    "фича и ревью",
    "пул акций",
    "реквизиты счёта",
    "деплойный скрипт и коммитить",
    "бэкендер и фронтендер",
    "пайтоновский модуль",
    "пул. Отклонён",
    "пул, акций",
    "пу лреквест",
    "https://github.com/a/коммит",
    "см. example.com/деплой",
    "пиши на деплой@пример.рф",
    "C:\\проекты\\бэкенд",
    "переменная мой_деплой и --деплой",
    "файл деплой.sh",
    "выполни `git push деплой` сейчас",
    "в коде `бэкенд`",
    "git@github.com:org/repo.git",
    "https://github.com/vercel/next.js",
    "пакет my-react-app и react-dom",
    "напиши import json",
    "модуль \"json\"",
    "npm run build",
    "we like pull requests and deploy",
    "Python, Figma, Go",
    "Деплоить будем завтра",
    "деп\u{301}лой",
    "2деплой деплой2",
    "Завтра в 15.30 команда обсуждает потребление мандаринов.",
    "мы посадили редис на даче",
    "она весела и мила",
    "клод уехал в отпуск",
    "бассейн, пул и бар",
    "квест в пуле не нужен",
    "пиар отдел и пи ар",
    "он ушёл в бранч на бранч",
    "мы пьём кофе на бранче",
    "драфт закона готов",
    "вышел новый релиз группы",
    "сервер официанта",
    "агент по недвижимости",
    "кэш из банкомата",
    "терминал аэропорта",
    "токен для метро",
    "в ветке сирени",
    "сборка мебели",
    "миграция птиц",
    "репозиторий на полке",
    "модуль космической станции",
    "тест на беременность",
    "лог дерева",
    "баг в коде",
    "фикс цена",
    "контейнер с мусором",
    "кластер галактик",
    "скрипт фильма",
    "интерфейс понятный",
    "конфиг и плагин",
    "пакет молока",
    "запрос в архив",
    "у него свой стиль, свой стейт",
    "Мейн Рид писал романы",
    "тулуп и кол",
    "раг из Азии",
    "вайт и блэк",
    "джест рукой",
    "эжур на платье",
    "кодекс чести",
    "курсор на экране",
    "монго бонго",
    "дино и динозавры",
    "кот наплакал",
    "тут пром зона",
    "ай да Пушкин",
    "сияй, звезда",
    "и шью, и крою",
    "сиди рядом, си ди диск",
    "клауд атлас",
    "систем много",
    "апиарий и апиды",
    "мержить будем потом",
    "реквиестант",
    "пулемёт",
    "коммитет",
    "деплоить и деплоил",
    "бэкендовый код",
    "ревьюер пришёл",
    "это был деплой войск на границе",
    "после деплоя сил и деплой десанта",
    "на картине танец монго",
    "монго",
    "в монго",
    "сильно ношен",
    "ношеный пиджак, призма света",
    "курсор мыши",
    "наведи курсор на кнопку",
    "налоговый кодекс и клод",
    "он вит гнездо",
    "лентер",
];

#[test]
fn converts() {
    let terms = Terms::builtin();
    for &(input, expected) in CONVERTED {
        assert_eq!(terms.apply(input), expected, "{input:?}");
    }
}

#[test]
fn leaves_alone() {
    const { assert!(UNCHANGED.len() >= CONVERTED.len()) };
    let terms = Terms::builtin();
    for &input in UNCHANGED {
        assert_eq!(terms.apply(input), input, "{input:?}");
    }
}

#[test]
fn idempotent() {
    let terms = Terms::builtin();
    for input in CONVERTED
        .iter()
        .map(|c| c.0)
        .chain(UNCHANGED.iter().copied())
    {
        let once = terms.apply(input);
        assert_eq!(terms.apply(&once), once, "{input:?}");
    }
}

fn user(written: &str, heard: &[&str]) -> UserTerm {
    UserTerm {
        written: written.into(),
        heard: heard.iter().map(|&h| h.into()).collect(),
    }
}

#[test]
fn user_entries_win() {
    let terms = Terms::with_user(&[
        user("Vercel", &["версель", "весел"]),
        user("PR", &["пул реквест"]),
        user("Redis", &["редис"]),
        user("Cursor", &["курсор"]),
    ]);
    for (input, expected) in [
        ("залей на весел", "залей на Vercel"),
        ("он весела", "он весела"),
        ("на верселе", "на Vercel"),
        ("открой пул реквест", "открой PR"),
        ("данные в редис", "данные в Redis"),
        ("открой курсор, нет курсора", "открой Cursor, нет курсора"),
        ("на суперверселе", "на суперверселе"),
        ("залей на vercel", "залей на Vercel"),
        ("деплой готов", "Deploy готов"),
    ] {
        assert_eq!(terms.apply(input), expected, "{input:?}");
        assert_eq!(terms.apply(expected), expected, "{input:?}");
    }
}

#[test]
fn user_only_has_no_builtin() {
    let terms = Terms::user_only(&[
        user("Пара слов", &["парослов"]),
        user("kwispr", &["квиспер"]),
    ]);
    assert_eq!(terms.apply("деплой и github"), "деплой и github");
    assert_eq!(terms.apply("Квиспер и парослов"), "kwispr и Пара слов");
    assert_eq!(Terms::user_only(&[]).apply("пул реквест"), "пул реквест");
}

#[test]
fn user_written_containing_its_heard_form_does_not_grow() {
    let terms = Terms::user_only(&[user("бот Деплой", &["деплой"])]);
    let once = terms.apply("наш деплой");
    assert_eq!(once, "наш бот Деплой");
    assert_eq!(terms.apply(&once), once);
}

#[test]
fn guesses_spoken_forms() {
    for (written, said) in [
        ("Vercel", "версель"),
        ("Netlify", "нетлифай"),
        ("Supabase", "супабейс"),
        ("OpenRouter", "опенраутер"),
        ("Grok", "грок"),
        ("LangChain", "лэнгчейн"),
        ("Turborepo", "турборепо"),
        ("XYZ", "икс уай зед"),
    ] {
        let terms = Terms::user_only(&[user(written, &[])]);
        assert_eq!(
            terms.apply(&format!("это {said} тут")),
            format!("это {written} тут")
        );
    }
}

#[test]
fn guesses_avoid_ordinary_words() {
    let names = [
        "Cursor", "Clerk", "Agent", "Docker", "Redis", "Comet", "Pool", "Post",
    ];
    let terms = Terms::user_only(&names.map(|n| user(n, &[])));
    let text = "курсор и клерк, агент и докер, редис и комет, пул и пост";
    assert_eq!(terms.apply(text), text);
}

#[test]
fn after_clean() {
    let terms = Terms::builtin();
    let config = Config {
        fillers: true,
        profanity: Some(ProfanityMode::Remove),
    };
    for (raw, expected) in [
        ("Ну, э, деплой прошёл.", "Deploy прошёл."),
        ("Открой, э-э, пул э реквест.", "Открой pull request."),
        ("Короче, бэкенд упал, вот.", "Backend упал."),
        ("Это, блядь, пайплайн.", "Это pipeline."),
        ("Настрой эм си пи сервер.", "Настрой MCP сервер."),
    ] {
        let out = terms.apply(&clean(raw, &config));
        assert_eq!(out, expected, "{raw:?}");
        assert_eq!(terms.apply(&clean(&out, &config)), out, "{raw:?}");
    }
}

#[test]
fn growing_partials_never_panic() {
    let terms = Terms::with_user(&[user("Vercel", &[])]);
    let text: String = CONVERTED.iter().map(|c| c.0).collect::<Vec<_>>().join(" ");
    for (end, _) in text.char_indices() {
        terms.apply(&text[..end]);
    }
}

#[test]
fn random_unicode() {
    const PIECES: &[&str] = &[
        "пул",
        "реквест",
        "деплой",
        "github",
        "мейн",
        "кун",
        "ё",
        "Ё",
        "İ",
        "ẞ",
        " ",
        "  ",
        "-",
        "‑",
        ".",
        ",",
        "!",
        "\n",
        "\r",
        "\t",
        "\u{a0}",
        "\u{2028}",
        "`",
        "\"",
        "«",
        "»",
        "—",
        "/",
        "_",
        "@",
        ":",
        "😀",
        "\u{301}",
        "\u{200b}",
        "中",
        "a",
        "1",
        "эм",
        "си",
        "пи",
        "в",
    ];
    let terms = Terms::with_user(&[
        user("Vercel", &["", "-", "  ", "İ"]),
        user("", &["пул"]),
        user("😀", &[]),
        user("A1", &[]),
    ]);
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _ in 0..20_000 {
        let mut text = String::new();
        for _ in 0..random(16) {
            if random(8) == 0 {
                text.extend(char::from_u32(random(0x2_0000) as u32));
            } else {
                text.push_str(PIECES[random(PIECES.len() as u64) as usize]);
            }
        }
        let once = terms.apply(&text);
        assert_eq!(terms.apply(&once), once, "{text:?}");
    }
}
