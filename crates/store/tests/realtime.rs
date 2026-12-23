//! P1-T8c (F-INBOX-3) : le relais du temps réel. Chaque `NOTIFY conv_changed` émis au COMMIT devient un changement
//! diffusé aux abonnés ; au démarrage (et après une connexion perdue), un « tout relire » couvre ce qui a pu manquer.

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use domain::ConversationId;
use store::realtime::{Change, Changes, Link, relay};

type R<T> = Result<T, Box<dyn Error>>;

const ID: &str = "0190a8f0-0000-7000-8000-0000000000c1";

#[tokio::test]
async fn ac_p1_t8c_relay_forwards_changed_conversations() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let mut seen = changes.subscribe();
    let running = tokio::spawn({
        let (pool, changes) = (pool.clone(), changes.clone());
        async move { relay(&pool, &changes, Duration::from_secs(25), |_| ()).await }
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

/// Relais TCP devant la base : quand `frozen` change, les connexions déjà ouvertes ne transmettent plus rien, sans se
/// fermer (réseau coupé sans préavis) ; les suivantes marchent.
async fn half_dead_proxy(to: String, frozen: tokio::sync::watch::Receiver<bool>) -> R<u16> {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = server.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = server.accept().await {
            let (to, mut frozen) = (to.clone(), frozen.clone());
            frozen.mark_unchanged();
            tokio::spawn(async move {
                let Ok(mut base) = tokio::net::TcpStream::connect(to).await else { return };
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut client, &mut base) => {}
                    _ = frozen.changed() => std::future::pending::<()>().await,
                }
            });
        }
    });
    Ok(port)
}

/// Audit du 22 déc. 2026 (08, T11) : le relais ne se dit vivant que si la base répond sur sa connexion d'écoute. À moitié
/// morte, elle est remplacée, et un « tout relire » couvre ce qui a manqué.
#[tokio::test]
async fn ac_p1_t8c_half_dead_listener_is_replaced() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let options = (*pool.connect_options()).clone();
    let (freeze, frozen) = tokio::sync::watch::channel(false);
    let port = half_dead_proxy(format!("{}:{}", options.get_host(), options.get_port()), frozen).await?;
    let through = sqlx::postgres::PgPoolOptions::new().connect_lazy_with(options.host("127.0.0.1").port(port));
    let changes = Changes::default();
    let mut seen = changes.subscribe();
    let (beats, silence) = (Arc::new(AtomicUsize::new(0)), Duration::from_millis(300));
    let replaced = Arc::new(AtomicUsize::new(0));
    let running = tokio::spawn({
        let (changes, beats, replaced) = (changes.clone(), Arc::clone(&beats), Arc::clone(&replaced));
        async move {
            relay(&through, &changes, silence, |link| {
                match link {
                    Link::Alive => &beats,
                    Link::Replaced => &replaced,
                }
                .fetch_add(1, Ordering::Relaxed);
            })
            .await
        }
    });
    let long = Duration::from_secs(10);
    assert_eq!(tokio::time::timeout(long, seen.recv()).await??, Change::Resync);
    // Sans aucune annonce, la base répond : le relais bat, sur la même connexion (pas de « tout relire » de plus).
    while beats.load(Ordering::Relaxed) < 4 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen.try_recv().is_err(), "connexion saine gardée");
    assert_eq!(replaced.load(Ordering::Relaxed), 0);
    freeze.send(true)?;
    assert_eq!(tokio::time::timeout(long, seen.recv()).await??, Change::Resync, "connexion morte remplacée");
    assert_eq!(replaced.load(Ordering::Relaxed), 1, "le remplacement est dit, une fois");
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(ID).execute(&pool).await?;
    let next = tokio::time::timeout(long, seen.recv()).await??;
    assert_eq!(next, Change::Conversation(ConversationId::parse(ID)?));
    running.abort();
    Ok(())
}

/// Tant que la base ne répond plus du tout, aucun battement : la sonde interne finit par nommer la tâche.
#[tokio::test]
async fn ac_p1_t8c_silent_database_stops_the_beat() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let options = (*pool.connect_options()).clone();
    let (freeze, frozen) = tokio::sync::watch::channel(false);
    let port = half_dead_proxy(format!("{}:{}", options.get_host(), options.get_port()), frozen).await?;
    // Une seule connexion : la remplaçante n'est jamais obtenue, comme avec une base muette.
    let through = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(2))
        .connect_lazy_with(options.host("127.0.0.1").port(port));
    let (beats, silence) = (Arc::new(AtomicUsize::new(0)), Duration::from_millis(200));
    let running = tokio::spawn({
        let beats = Arc::clone(&beats);
        let count = move |link| {
            beats.fetch_add(usize::from(link == Link::Alive), Ordering::Relaxed);
        };
        async move { relay(&through, &Changes::default(), silence, count).await }
    });
    while beats.load(Ordering::Relaxed) < 2 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    freeze.send(true)?;
    tokio::time::sleep(silence).await;
    let before = beats.load(Ordering::Relaxed);
    let ended = tokio::time::timeout(Duration::from_secs(10), running).await??;
    assert!(matches!(ended, sqlx::Error::PoolTimedOut), "rendu à la surveillance : {ended}");
    assert_eq!(beats.load(Ordering::Relaxed), before);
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
