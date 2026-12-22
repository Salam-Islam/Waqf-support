//! P1-T8c (F-INBOX-3) : le relais du temps réel. Chaque `NOTIFY conv_changed` émis au COMMIT devient un changement
//! diffusé aux abonnés ; au démarrage (et après une connexion perdue), un « tout relire » couvre ce qui a pu manquer.

use std::error::Error;
use std::time::Duration;

use domain::ConversationId;
use store::realtime::{Change, Changes, relay};

type R<T> = Result<T, Box<dyn Error>>;

const ID: &str = "0190a8f0-0000-7000-8000-0000000000c1";

#[tokio::test]
async fn ac_p1_t8c_relay_forwards_changed_conversations() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let mut seen = changes.subscribe();
    let running = tokio::spawn({
        let (pool, changes) = (pool.clone(), changes.clone());
        async move { relay(&pool, &changes).await }
    });
    let first = tokio::time::timeout(Duration::from_secs(5), seen.recv()).await??;
    assert_eq!(first, Change::Resync, "au démarrage, tout relire : des changements ont pu manquer");
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(ID).execute(&pool).await?;
    let next = tokio::time::timeout(Duration::from_secs(5), seen.recv()).await??;
    assert_eq!(next, Change::Conversation(ConversationId::parse(ID)?));
    // Une charge illisible (jamais émise par l'application) ne passe pas telle quelle : « tout relire ».
    sqlx::query("SELECT pg_notify('conv_changed', 'pas un identifiant')").execute(&pool).await?;
    let odd = tokio::time::timeout(Duration::from_secs(5), seen.recv()).await??;
    assert_eq!(odd, Change::Resync);
    running.abort();
    Ok(())
}

#[test]
fn ac_p1_t8c_late_subscriber_never_grows_the_queue() -> R<()> {
    // Un abonné qui ne lit pas : la file garde au plus `CHANGES_BUFFER` changements, et l'abonné apprend qu'il en a perdu.
    let changes = Changes::default();
    let mut late = changes.subscribe();
    let id = ConversationId::parse(ID)?;
    for _ in 0..=domain::limits::CHANGES_BUFFER {
        assert_eq!(changes.publish(Change::Conversation(id)), 1);
    }
    assert!(matches!(late.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Lagged(1))));
    // Sans abonné, publier ne fait rien et ne bloque pas.
    drop(late);
    assert_eq!(changes.publish(Change::Resync), 0);
    Ok(())
}

#[test]
fn ac_p1_t8c_close_tells_every_stream() -> R<()> {
    // Arrêt du serveur : chaque flux, déjà ouvert ou ouvert ensuite, apprend qu'il doit se fermer.
    let changes = Changes::default();
    let before = changes.closing();
    assert!(!*before.borrow());
    changes.close();
    assert!(*before.borrow(), "flux déjà ouvert");
    assert!(*changes.closing().borrow(), "flux ouvert après l'arrêt");
    Ok(())
}
