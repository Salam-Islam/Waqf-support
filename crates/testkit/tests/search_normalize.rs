//! P2-T5a : la fonction SQL `search_normalize` (migration 0062) donne la même forme que `domain::search::normalize`,
//! sur des textes tirés au hasard (arabe, français, mélange) et sur chaque caractère des alphabets concernés.

use domain::search::normalize;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use sqlx::PgPool;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Sortie de la fonction SQL pour chaque texte, dans l'ordre.
async fn in_sql(pool: &PgPool, texts: &[String]) -> TestResult<Vec<String>> {
    let out: Vec<(String,)> = sqlx::query_as(
        "SELECT public.search_normalize(t) FROM unnest($1::text[]) WITH ORDINALITY AS u(t, n) ORDER BY n",
    )
    .bind(texts)
    .fetch_all(pool)
    .await?;
    Ok(out.into_iter().map(|(text,)| text).collect())
}

/// Compare SQL et code ; la première différence est montrée avec ses points de code.
async fn same_as_code(pool: &PgPool, texts: &[String]) -> TestResult {
    let sql = in_sql(pool, texts).await?;
    assert_eq!(sql.len(), texts.len());
    for (text, sql) in texts.iter().zip(&sql) {
        let code = normalize(text);
        let points = |s: &str| s.chars().map(|c| format!("{:04X}", u32::from(c))).collect::<Vec<_>>().join(" ");
        assert_eq!(sql, &code, "texte {} : SQL {} ≠ code {}", points(text), points(sql), points(&code));
    }
    Ok(())
}

/// Blancs et invisibles qu'un email contient souvent : retour à la ligne, espace insécable, marques de direction.
fn blank_or_invisible() -> impl Strategy<Value = char> {
    prop_oneof![
        Just('\n'),
        Just('\r'),
        Just('\t'),
        Just('\u{00A0}'),
        Just('\u{2003}'),
        Just('\u{200B}'),
        Just('\u{200F}'),
        Just('\u{061C}'),
        Just('\u{FEFF}'),
        Just('\u{202E}'),
    ]
}

fn sample(strategy: impl Strategy<Value = String>, count: usize) -> TestResult<Vec<String>> {
    let mut runner = TestRunner::deterministic();
    (0..count).map(|_| Ok(strategy.new_tree(&mut runner).map_err(|e| e.to_string())?.current())).collect()
}

#[tokio::test]
async fn ac_p2_t5_sql_normalize_matches_code_on_samples() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let arabic = proptest::collection::vec(
        prop_oneof![proptest::char::range('\u{0600}', '\u{06FF}'), Just(' '), Just('\u{0640}'), blank_or_invisible(),],
        0..48,
    );
    let french = proptest::collection::vec(
        prop_oneof![
            proptest::char::range(' ', '~'),
            proptest::char::range('\u{00A0}', '\u{017F}'),
            proptest::char::range('\u{0300}', '\u{036F}'),
            Just('İ'),
            blank_or_invisible(),
        ],
        0..48,
    );
    let mixed = proptest::collection::vec(
        prop_oneof![
            proptest::char::range('\u{0600}', '\u{06FF}'),
            proptest::char::range(' ', '\u{024F}'),
            proptest::char::range('\u{0300}', '\u{036F}'),
            proptest::char::range('\u{0370}', '\u{03FF}'),
            Just('Σ'),
            Just(' '),
            blank_or_invisible(),
        ],
        0..48,
    );
    let collect = |v: Vec<char>| v.into_iter().collect::<String>();
    for strategy in
        [arabic.prop_map(collect).boxed(), french.prop_map(collect).boxed(), mixed.prop_map(collect).boxed()]
    {
        same_as_code(&pool, &sample(strategy, 2_000)?).await?;
    }
    Ok(())
}

/// Points de code où le code et la base diffèrent, connus et acceptés (relevé du 22 déc. 2026 : Rust 1.100, Unicode 17 ;
/// PostgreSQL 18.7, Unicode 16) : 48 lettres dont Unicode 17 a ajouté la minuscule (latin étendu D et E, Beria
/// Erfe, latin étendu G), que `lower` de la base ne connaît pas encore. Aucune n'est arabe ni française.
/// Une montée de version qui les rapproche fait échouer ce test : retirer alors le point de la liste.
const KNOWN_GAPS: [(char, char); 23] = [
    ('\u{A7CE}', '\u{A7CE}'),
    ('\u{A7D2}', '\u{A7D2}'),
    ('\u{A7D4}', '\u{A7D4}'),
    ('\u{A7DD}', '\u{A7DD}'),
    ('\u{A7E2}', '\u{A7E2}'),
    ('\u{AB6C}', '\u{AB6D}'),
    ('\u{16EA0}', '\u{16EB8}'),
    ('\u{1DF40}', '\u{1DF40}'),
    ('\u{1DF48}', '\u{1DF48}'),
    ('\u{1DF4A}', '\u{1DF4A}'),
    ('\u{1DF4D}', '\u{1DF4D}'),
    ('\u{1DF51}', '\u{1DF51}'),
    ('\u{1DF68}', '\u{1DF68}'),
    ('\u{1DF6A}', '\u{1DF6A}'),
    ('\u{1DF6C}', '\u{1DF6C}'),
    ('\u{1DF6E}', '\u{1DF6E}'),
    ('\u{1DF72}', '\u{1DF72}'),
    ('\u{1DF74}', '\u{1DF74}'),
    ('\u{1DF76}', '\u{1DF76}'),
    ('\u{1DF78}', '\u{1DF78}'),
    ('\u{1DF7A}', '\u{1DF7A}'),
    ('\u{1DF7C}', '\u{1DF7C}'),
    ('\u{1DF7E}', '\u{1DF7E}'),
];

fn known_gap(c: char) -> bool {
    KNOWN_GAPS.iter().any(|(first, last)| (*first..=*last).contains(&c))
}

/// Tout Unicode (hors substituts), chaque caractère seul, entre deux lettres, et après Σ (le sigma final dépend de ses
/// voisins) : même sortie, sauf les écarts de `KNOWN_GAPS`, qui doivent encore différer.
#[tokio::test]
async fn ac_p2_t5_sql_normalize_matches_code_per_char() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let all: Vec<char> = ('\u{1}'..=char::MAX).collect();
    for chunk in all.chunks(65_536) {
        let same: Vec<char> = chunk.iter().copied().filter(|c| !known_gap(*c)).collect();
        let texts: Vec<String> = same.iter().flat_map(|c| [c.to_string(), format!("a{c}b"), format!("Σ{c}")]).collect();
        same_as_code(&pool, &texts).await?;
    }
    for (first, last) in KNOWN_GAPS {
        for c in first..=last {
            let texts = [c.to_string(), format!("a{c}b"), format!("Σ{c}")].map(String::from);
            let sql = in_sql(&pool, &texts).await?;
            let differs = texts.iter().zip(&sql).any(|(text, sql)| normalize(text) != *sql);
            assert!(differs, "U+{:04X} ne diffère plus : le retirer de KNOWN_GAPS", u32::from(c));
        }
    }
    Ok(())
}
