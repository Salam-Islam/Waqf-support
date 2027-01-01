//! P1-T25b : une phrase de « Demander » lue par le modèle, avec un faux modèle. Phrases inventées.

use ai::llm::{ChatReply, ChatRequest, LlmClient, LlmError};
use ai::profile::{Hosting, Profile};
use ai::scripted::ScriptedLlm;
use domain::ai_run::Usage;
use domain::parole_menu::Unread;
use domain::{Locale, Timestamp};
use jobs::ai_orders::OrderReader;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use store::ai_runs::spent;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MENU: [&str; 3] = ["voir mes demandes", "ouvrir le bot", "la marquer résolue"];
const PHRASE: &str = "c'est bon pour celle-ci";

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_796_121_600_000_000)?)
}

fn reply(text: &str) -> Result<ChatReply, LlmError> {
    Ok(ChatReply { text: text.to_owned(), input_tokens: 700, output_tokens: 9 })
}

fn reader<C: LlmClient + Sync>(pool: &PgPool, profile: Profile, client: C) -> OrderReader<C> {
    OrderReader::new(pool.clone(), profile, client, "modele-essai".to_owned(), Duration::from_millis(300))
}

async fn allow(pool: &PgPool, on: bool, calls: i32) -> R {
    sqlx::query("UPDATE service_settings SET ai_on = $1, ai_calls_a_day = $2")
        .bind(on)
        .bind(calls)
        .execute(pool)
        .await?;
    Ok(())
}

async fn used(pool: &PgPool) -> R<Usage> {
    Ok(spent(&mut *pool.acquire().await?, now()?).await?)
}

#[tokio::test]
async fn ac_p1_t25_model_reads_only_when_on_and_within_budget() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let llm = ScriptedLlm::new(vec![reply(r#"{"fiches": [3]}"#), reply("je ne sais pas"), reply(r#"{"fiches": [1]}"#)]);
    let reader = reader(&pool, Profile::local(), llm);
    // Éteinte : rien n'est lu ni compté.
    allow(&pool, false, 2).await?;
    assert_eq!(reader.read(&MENU, PHRASE, now()?).await, Err(Unread::Off));
    assert_eq!((reader.client.requests().len(), used(&pool).await?), (0, Usage::default()));
    // Cette fonction éteinte, l'IA allumée pour le reste : pareil.
    allow(&pool, true, 2).await?;
    sqlx::query("UPDATE service_settings SET ai_uses = '{orders:off}'").execute(&pool).await?;
    assert_eq!(reader.read(&MENU, PHRASE, now()?).await, Err(Unread::Off));
    assert_eq!((reader.client.requests().len(), used(&pool).await?), (0, Usage::default()));
    sqlx::query("UPDATE service_settings SET ai_uses = '{}'").execute(&pool).await?;
    // Allumée : une ligne du menu, puis une réponse illisible ; les deux sont comptées, la troisième n'a plus de budget.
    allow(&pool, true, 2).await?;
    assert_eq!(reader.read(&MENU, PHRASE, now()?).await, Ok(Some(2)));
    assert_eq!(used(&pool).await?, Usage { calls: 1, input_tokens: 700, output_tokens: 9 });
    assert_eq!(reader.read(&MENU, PHRASE, now()?).await, Err(Unread::Failed));
    assert_eq!(used(&pool).await?.calls, 2);
    assert_eq!(reader.read(&MENU, PHRASE, now()?).await, Err(Unread::Budget));
    assert_eq!(reader.client.requests().len(), 2);
    Ok(())
}

/// La phrase peut porter un nom : elle ne part jamais vers un service extérieur.
#[tokio::test]
async fn ac_p1_t25_model_outside_reads_nothing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    allow(&pool, true, 5).await?;
    let llm = ScriptedLlm::new(vec![reply(r#"{"fiches": [1]}"#)]);
    let far = Profile::new("ailleurs", Hosting::External, 100_000, 3_000, Duration::from_mins(1))?;
    let reader = reader(&pool, far, llm);
    assert_eq!(reader.read(&MENU, PHRASE, now()?).await, Err(Unread::Off));
    assert_eq!((reader.client.requests().len(), used(&pool).await?), (0, Usage::default()));
    Ok(())
}

/// Un modèle qui ne répond jamais.
struct Silent;

impl LlmClient for Silent {
    fn complete(&self, _request: &ChatRequest) -> impl Future<Output = Result<ChatReply, LlmError>> + Send {
        std::future::pending()
    }
}

#[tokio::test]
async fn ac_p1_t25_model_reads_one_phrase_at_a_time_and_not_forever() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    allow(&pool, true, 5).await?;
    let reader = Arc::new(reader(&pool, Profile::local(), Silent));
    let (first, when) = (reader.clone(), now()?);
    let waiting = tokio::spawn(async move { first.read(&MENU, PHRASE, when).await });
    // Une lecture finie avant d'avoir commencé à compter est une faute : l'essai échoue au lieu d'attendre.
    while used(&pool).await?.calls == 0 {
        assert!(!waiting.is_finished(), "rien n'a été compté");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(reader.read(&MENU, PHRASE, now()?).await, Err(Unread::Busy));
    // Le délai passé, la phrase est rendue ; la dépense au pire reste comptée, la suivante peut être lue.
    assert_eq!(waiting.await?, Err(Unread::Failed));
    assert_eq!(used(&pool).await?, Usage { calls: 1, input_tokens: 24_000, output_tokens: 60 });
    assert_eq!(reader.read(&MENU, PHRASE, now()?).await, Err(Unread::Failed), "son tour est venu");
    assert_eq!(used(&pool).await?.calls, 2);
    Ok(())
}

/// P1-T25c : « dis-lui que c'est réparé » : même réglage, même budget ; un sujet réservé par l'organisation n'est pas écrit.
#[tokio::test]
async fn ac_p1_t25_told_words_are_written_within_the_same_budget() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let text = "Bonjour, le problème d'affichage est maintenant réparé.";
    let reader = reader(
        &pool,
        Profile::local(),
        ScriptedLlm::new(vec![
            reply(text),
            reply(r#"{"avis_religieux": "non", "sujet": "outil"}"#),
            reply("Réparé depuis 3 jours."),
        ]),
    );
    let french = Locale::parse("fr")?;
    allow(&pool, false, 5).await?;
    assert_eq!(reader.write(&french, "c'est réparé", now()?).await, Err(Unread::Off));
    // Écrire puis relire : deux appels. S'il n'en reste qu'un, rien n'est commencé.
    allow(&pool, true, 4).await?;
    assert_eq!(reader.write(&french, "la prière est à 13h30", now()?).await, Err(Unread::Refused));
    sqlx::query("UPDATE service_settings SET ai_topics = ARRAY['Dons : reçu fiscal']").execute(&pool).await?;
    assert_eq!(reader.write(&french, "son reçu fiscal est parti", now()?).await, Err(Unread::Refused));
    assert_eq!((reader.client.requests().len(), used(&pool).await?), (0, Usage::default()));
    assert_eq!(reader.write(&french, "c'est réparé", now()?).await, Ok(text.to_owned()));
    assert_eq!(used(&pool).await?, Usage { calls: 2, input_tokens: 1_400, output_tokens: 18 });
    assert_eq!(reader.write(&french, "c'est réparé", now()?).await, Err(Unread::Refused));
    assert_eq!(reader.write(&french, "c'est réparé", now()?).await, Err(Unread::Budget), "un seul reste");
    assert_eq!((reader.client.requests().len(), used(&pool).await?.calls), (3, 3));
    Ok(())
}
