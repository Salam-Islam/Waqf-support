//! Mettre en ligne une seule correction, ou retirer un sujet (P5-T6, BOT §6.2 et §6.3). La nouvelle version part de la version
//! en ligne, relue et contrôlée comme au chargement, et n'en change qu'un élément : le texte d'une réponse (celui du jour dans
//! la bibliothèque), les textes d'un bloc (ceux des changements en attente), ou un sujet qui mène désormais à l'équipe. Les
//! autres réponses gardent leur copie ; les changements en attente et leurs gestes restent tels quels. Mêmes contrôles que la
//! mise en ligne (`bot_review::publish`) : empreinte montrée, deuxième personne (V1), clé d'accès du geste (AC-BOT-4), quota.
//! Un défaut que la version en ligne a déjà n'empêche rien : seul un défaut de plus refuse, pour qu'un retrait passe toujours.

use domain::authz::{CanFollowBot, CanPublishBot};
use domain::bot::graph::{BlockId, GraphDraft, correct, withdraw};
use domain::bot::graph_ready::check_graph;
use domain::bot::{Level, Message, ResponseUse};
use domain::response::AllowedLinks;
use domain::rights::Right;
use domain::{BotOpId, Locale, ResponseId, Timestamp, limits};
use kb::bot_format::CitedResponse;
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::bot::{self, BotStoreError, Live};
use crate::bot_approval;
use crate::bot_history::{self, Content, Kept};
use crate::bot_key::{self, BotKey};
use crate::bot_live::{LoadCause, VersionRow, audited, locked, verdict, version_row};
use crate::bot_proposal::Ready;
use crate::bot_review::{
    ContentDigest, NewVersion, Rules, Stored, approver, library_of, number_u64, quota, read_shown, replayed,
    second_person_reasons, stored, write_version,
};
use crate::bot_rollback;
use crate::sessions::ReauthPurpose;

/// Le seul élément qui change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Response(ResponseId),
    Block(BlockId),
    Withdraw(BlockId),
}

/// Une demande : l'élément, la version en ligne montrée, l'empreinte du contenu montré, la note.
#[derive(Debug, Clone)]
pub struct Fix {
    pub op: BotOpId,
    pub what: What,
    pub live: u64,
    pub seen: ContentDigest,
    pub note: Message,
}

/// Ce que montre la page, lu dans un même état de la base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub live: u64,
    pub before: Content,
    /// `None` : ce changement ne peut pas partir seul (`ready` dit pourquoi).
    pub after: Option<Content>,
    pub ready: Ready,
    /// Ce texte a été écarté par un retour arrière : il se tranche d'abord.
    pub discarded: bool,
}

/// `None` : rien à corriger ou à retirer ici, ou aucune version en ligne lisible. [`put`] revérifie tout, journal d'audit compris.
pub async fn propose(
    conn: &mut PgConnection,
    reader: &CanFollowBot,
    what: What,
    allowed: &AllowedLinks,
    now: Timestamp,
) -> Result<Option<Proposal>, BotStoreError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let live: Option<i64> = sqlx::query_scalar("SELECT version FROM bot_live WHERE id = 1").fetch_one(&mut *tx).await?;
    let Some(number) = live else { return Ok(None) };
    let live = number_u64(number)?;
    let Some(Kept::Content(before)) = bot_history::content(&mut tx, reader, live).await? else { return Ok(None) };
    let row = version_row(&mut tx, number).await?;
    let (copy, digest) = match build(&mut tx, what, (&row, number, None), allowed).await {
        Ok(built) => built,
        Err(BotStoreError::Alone) => return Ok(None),
        Err(error) => {
            let ready = match error {
                BotStoreError::NotReady => Ready::No,
                BotStoreError::TooLarge => Ready::TooLarge,
                BotStoreError::LinkRefused | BotStoreError::Corrupt => Ready::Unreadable,
                error => return Err(error),
            };
            return Ok(Some(Proposal { live, before, after: None, ready, discarded: false }));
        }
    };
    let discarded = match set_aside(&mut tx, what, &copy).await {
        Err(BotStoreError::Discarded) => true,
        other => other.map(|()| false)?,
    };
    let ready = Ready::Yes {
        digest,
        second: second_person_reasons(&mut tx, &copy).await?,
        approvals: bot_approval::given(&mut tx, reader.agent(), &digest, now).await?,
    };
    let (graph, languages, responses, official) = read_shown(&copy)?;
    tx.commit().await?;
    let after = Content { digest, languages, graph, responses, official };
    Ok(Some(Proposal { live, before, after: Some(after), ready, discarded }))
}

/// Met en ligne ce seul changement, dans une seule transaction. Rend le numéro de la version ; une opération rejouée par le même
/// auteur pour le même contenu rend le numéro déjà créé.
pub async fn put(
    conn: &mut PgConnection,
    audit_reader: Option<&mut PgConnection>,
    editor: &CanPublishBot,
    key: BotKey<'_>,
    ask: Fix,
    rules: Rules<'_>,
    now: Timestamp,
) -> Result<u64, BotStoreError> {
    let audit = match audit_reader {
        Some(reader) => Some(audited(reader, i64::try_from(ask.live).map_err(|_| BotStoreError::NoVersion)?).await?),
        None => None,
    };
    for _ in 0..limits::BOT_VERSION_WRITE_TRIES_MAX {
        match once(conn, editor, key, &ask, audit.clone(), rules, now).await {
            Err(BotStoreError::Busy) => {}
            Err(BotStoreError::Conflict) => {
                return match replayed(conn, editor, ask.op).await? {
                    Some((number, content)) if content.as_slice() == ask.seen.as_bytes().as_slice() => {
                        number_u64(number)
                    }
                    _ => Err(BotStoreError::Conflict),
                };
            }
            other => return other,
        }
    }
    Err(BotStoreError::Busy)
}

/// Empreintes et auteur notés à l'audit, comme [`audited`] les rend.
type Audited = Option<(String, String, Option<String>)>;

async fn once(
    conn: &mut PgConnection,
    editor: &CanPublishBot,
    key: BotKey<'_>,
    ask: &Fix,
    audit: Option<Audited>,
    rules: Rules<'_>,
    now: Timestamp,
) -> Result<u64, BotStoreError> {
    let op = ask.op.as_uuid().to_string();
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    // Le pointeur sert de verrou, comme à la mise en ligne.
    let (Live::Running { version: live } | Live::Stopped { version: Some(live) }) = locked(&mut tx).await? else {
        return Err(BotStoreError::NoVersion);
    };
    let used: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bot_versions WHERE op_id = $1::uuid)")
        .bind(&op)
        .fetch_one(&mut *tx)
        .await?;
    if used {
        return Err(BotStoreError::Conflict);
    }
    if live != ask.live {
        return Err(BotStoreError::Changed);
    }
    let number = i64::try_from(live).map_err(|_| BotStoreError::Corrupt)?;
    let row = version_row(&mut tx, number).await?;
    let (copy, content) = build(&mut tx, ask.what, (&row, number, audit), rules.allowed).await?;
    if content != ask.seen {
        return Err(BotStoreError::Changed);
    }
    let approver = approver(&mut tx, editor, rules.second, (&copy, &content), now).await?;
    let (origin, purpose, origins, max) = match ask.what {
        What::Response(_) | What::Block(_) => {
            ("fix", ReauthPurpose::BotFix(content), &["publish", "fix"][..], limits::BOT_PUBLISH_PER_DAY_MAX)
        }
        What::Withdraw(_) => {
            ("withdraw", ReauthPurpose::BotWithdraw(content), &["withdraw"][..], limits::BOT_WITHDRAW_PER_DAY_MAX)
        }
    };
    bot_key::require(&mut tx, editor.agent(), key, (Right::PublishBot, purpose), now).await?;
    set_aside(&mut tx, ask.what, &copy).await?;
    quota(&mut tx, editor.agent(), origins, max, now).await?;
    let new = NewVersion { origin, author: Some(editor.agent()), approver, op: Some(op), note: ask.note.as_str() };
    let number = write_version(&mut tx, new, &copy, &content, now).await?;
    if let What::Withdraw(id) = ask.what {
        // Les changements en attente portent encore ce sujet : sans marque, la mise en ligne suivante le remettrait sans le dire.
        sqlx::query(
            "INSERT INTO bot_discarded (version, change, block) SELECT $1, 'kind', $2
             WHERE NOT EXISTS (SELECT 1 FROM bot_discarded WHERE change = 'kind' AND block = $2)",
        )
        .bind(number)
        .bind(i64::from(id.get()))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    number_u64(number)
}

/// Une correction ne remet pas en ligne un texte écarté par un retour arrière (`Discarded`). Un retrait ne remet rien.
async fn set_aside(tx: &mut Transaction<'_, Postgres>, what: What, copy: &Stored) -> Result<(), BotStoreError> {
    if !matches!(what, What::Withdraw(_)) {
        bot_rollback::kept_marks(tx, &copy.languages, copy.texts.as_bytes()).await?;
    }
    Ok(())
}

/// La version en ligne avec ce seul changement. `Alone` : il n'y en a pas ; `NotReady` : il ajoute un défaut qui bloque.
async fn build(
    tx: &mut Transaction<'_, Postgres>,
    what: What,
    (row, number, audit): (&VersionRow, i64, Option<Audited>),
    allowed: &AllowedLinks,
) -> Result<(Stored, ContentDigest), BotStoreError> {
    let exchange = verdict(row, number, allowed, audit).map_err(|cause| match cause {
        LoadCause::LinkRefused => BotStoreError::LinkRefused,
        LoadCause::Tampered | LoadCause::Unreadable => BotStoreError::Corrupt,
    })?;
    let served: Vec<Locale> =
        row.1.iter().map(|code| Locale::parse(code)).collect::<Result<_, _>>().map_err(|_| BotStoreError::Corrupt)?;
    let live = exchange.draft();
    let (graph, asked) = match what {
        What::Response(id) => (live.graph().clone(), Some(id)),
        What::Block(id) => {
            let draft = bot::draft(tx).await?.ok_or(BotStoreError::Alone)?;
            (correct(live.graph(), draft.graph(), id).ok_or(BotStoreError::Alone)?, None)
        }
        What::Withdraw(id) => (withdraw(live.graph(), id).ok_or(BotStoreError::Alone)?, None),
    };
    // Ce que lit « prêt » pour la version en ligne : la bibliothèque du jour, sauf les réponses, dont elle garde la copie.
    let asked: Vec<ResponseId> = asked.into_iter().collect();
    let (mut was, fresh) = library_of(tx, live.graph(), &asked, &served, allowed).await?;
    let mut next = was.clone();
    was.responses = exchange.responses().iter().map(kept).collect();
    next.responses.extend(was.responses.iter().filter(|(id, _)| !asked.contains(id)).cloned());
    let before = check_graph(live.graph(), &was);
    if check_graph(&graph, &next).iter().any(|f| f.level == Level::Error && !before.contains(f)) {
        return Err(BotStoreError::NotReady);
    }
    let cited = bot::cited(&graph);
    let same = exchange.responses().iter().filter(|c| cited.contains(&c.id) && !asked.contains(&c.id)).cloned();
    let responses = same.chain(fresh).collect();
    let draft = GraphDraft::new(graph, live.revision(), live.next_block(), live.next_flow());
    let built = stored(&draft.map_err(|_| BotStoreError::Corrupt)?, &served, responses)?;
    if built.1.as_bytes().as_slice() == row.3.as_slice() { Err(BotStoreError::Alone) } else { Ok(built) }
}

/// L'état d'une réponse d'après sa copie en ligne.
fn kept(cited: &CitedResponse) -> (ResponseId, ResponseUse) {
    let lengths = cited.texts.iter().map(|(locale, text)| (*locale, text.authored().chars().count())).collect();
    (cited.id, if cited.official { ResponseUse::Official { lengths } } else { ResponseUse::Usable { lengths } })
}
