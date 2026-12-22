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

fn sample(strategy: impl Strategy<Value = String>, count: usize) -> TestResult<Vec<String>> {
    let mut runner = TestRunner::deterministic();
    (0..count).map(|_| Ok(strategy.new_tree(&mut runner).map_err(|e| e.to_string())?.current())).collect()
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p2_t5_sql_normalize_matches_code_on_samples(pool: PgPool) -> TestResult {
    let arabic = proptest::collection::vec(
        prop_oneof![proptest::char::range('\u{0600}', '\u{06FF}'), Just(' '), Just('\u{0640}')],
        0..48,
    );
    let french = proptest::collection::vec(
        prop_oneof![
            proptest::char::range(' ', '~'),
            proptest::char::range('\u{00A0}', '\u{017F}'),
            proptest::char::range('\u{0300}', '\u{036F}'),
            Just('İ'),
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

/// Chaque caractère, seul puis entre deux lettres (le sigma final dépend de ses voisins), de l'ASCII imprimable au
/// bloc arabe, plus les chiffres persans et le grec.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p2_t5_sql_normalize_matches_code_per_char(pool: PgPool) -> TestResult {
    let chars = (' '..='\u{06FF}').filter(|c| !c.is_control());
    let texts: Vec<String> = chars.flat_map(|c| [c.to_string(), format!("a{c}b"), format!("Σ{c}")]).collect();
    same_as_code(&pool, &texts).await
}
