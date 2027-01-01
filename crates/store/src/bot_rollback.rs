//! Retour arrière (P5-T3b4b, BOT §6.5, X40) : le contenu d'une ancienne version est copié à l'identique sous un nouveau
//! numéro (origine `rollback`), après contrôle de ses empreintes (et de l'audit de sa mise en ligne quand le lecteur
//! `app_ro` est donné) et relecture de ses liens et coordonnées avec la liste du jour ; le pointeur bouge sans changer
//! l'état. Les changements en attente restent tels quels : ils valent la dernière mise en ligne (ou la première version)
//! plus les gestes. Les écarts entre ce contenu et la version remise y sont marqués (`bot_discarded`) : la mise en
//! ligne suivante est refusée tant qu'il en reste un qui n'est ni annulé (l'élément a repris la valeur en ligne) ni
//! confirmé ([`confirm`]). Hors du quota des mises en ligne, avec son propre quota par compte
//! (`BOT_ROLLBACK_PER_DAY_MAX`). Une version plus ancienne que la précédente attend l'accord
//! d'une deuxième personne (V1, [`bot_approval`]). Exige `CanPublishBot` (D11), comme la mise en ligne, et la clé d'accès
//! signée pour le contenu remis ou pour l'écart confirmé ([`bot_key`]).

use domain::audit::{AuditActor, AuditCode, AuditValue};
use domain::authz::{CanEditBot, CanFollowBot, CanPublishBot};
use domain::bot::Message;
use domain::bot::graph::{
    self, BlockId, BlockKind, Button, Flow, FlowId, Graph, GraphChange, GraphDraft, TextOf, became, compare,
};
use domain::response::{AllowedLinks, ResponseError, ResponseText, TextKind};
use domain::rights::Right;
use domain::{BotOpId, Locale, ResponseId, Timestamp, limits};
use kb::bot_format::{self, FormatError, RawResponse};
use sqlx::{Connection, PgConnection, Postgres, Transaction};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use crate::bot::{self, BotStoreError, Step, applied, draft_locked};
use crate::bot_approval::{self, Approval};
use crate::bot_history::{self, Kept};
use crate::bot_key::{self, BotKey};
use crate::bot_live::{audited, locked, record};
use crate::bot_review::{
    ContentDigest, NewVersion, Rules, Stored, content_of, has_version, number_u64, quota, record_digest, replayed,
    write_version,
};
use crate::bot_rules;
use crate::responses::{self, Editor};
use crate::sessions::ReauthPurpose;

/// Une demande de retour : la version visée, l'empreinte de son contenu montrée à la personne, et la note.
#[derive(Debug, Clone)]
pub struct Rollback {
    pub op: BotOpId,
    pub target: u64,
    /// La version en ligne montrée, à laquelle la personne a comparé la version visée.
    pub live: u64,
    pub seen: ContentDigest,
    pub note: Message,
}

/// Remet le contenu d'une version passée sous un nouveau numéro, dans une seule transaction. Rend ce numéro ; une
/// opération rejouée par le même auteur pour le même contenu rend le numéro déjà créé, sans second effet.
/// Sans `audit_reader` (secret de `app_ro` absent), une ancienne ligne réécrite avec des empreintes recalculées n'est
/// pas détectée ici ; le contrôle au chargement, lui, la verra dès que le secret existe.
pub async fn rollback(
    conn: &mut PgConnection,
    audit_reader: Option<&mut PgConnection>,
    editor: &CanPublishBot,
    key: BotKey<'_>,
    ask: Rollback,
    rules: Rules<'_>,
    now: Timestamp,
) -> Result<u64, BotStoreError> {
    let (op, seen) = (ask.op, ask.seen);
    let audit = match audit_reader {
        Some(reader) => Some(audited(reader, i64::try_from(ask.target).map_err(|_| BotStoreError::NoVersion)?).await?),
        None => None,
    };
    for _ in 0..limits::BOT_VERSION_WRITE_TRIES_MAX {
        match once(conn, editor, key, ask.clone(), audit.clone(), rules, now).await {
            // Chaîne d'audit allongée par une autre transaction depuis l'instantané : tout est rejoué.
            Err(BotStoreError::Busy) => {}
            Err(BotStoreError::Conflict) => {
                return match replayed(conn, editor, op).await? {
                    Some((number, content)) if content.as_slice() == seen.as_bytes().as_slice() => number_u64(number),
                    _ => Err(BotStoreError::Conflict),
                };
            }
            other => return other,
        }
    }
    Err(BotStoreError::Busy)
}

/// Ce que montre la page qui propose un retour (P5-T6d), lu dans un même état de la base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// La version en ligne.
    pub live: u64,
    pub before: Kept,
    /// La version à remettre.
    pub after: Kept,
    /// Elle cite un lien ou des coordonnées sortis de la liste du jour : elle ne se remet pas.
    pub link_refused: bool,
    /// L'accord d'une deuxième personne est demandé.
    pub second: bool,
    /// Les accords encore valables sur ce contenu, pour la personne qui lit.
    pub approvals: Vec<Approval>,
}

/// `None` : cette version ne se remet pas (inconnue, en ligne, plus récente, ou aucune en ligne). [`rollback`] revérifie tout, journal d'audit compris.
pub async fn propose(
    conn: &mut PgConnection,
    reader: &CanFollowBot,
    target: u64,
    rules: Rules<'_>,
    now: Timestamp,
) -> Result<Option<Proposal>, BotStoreError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let live: Option<i64> = sqlx::query_scalar("SELECT version FROM bot_live WHERE id = 1").fetch_one(&mut *tx).await?;
    let Some(live) = live.map(number_u64).transpose()?.filter(|live| target < *live) else { return Ok(None) };
    let Some(after) = bot_history::content(&mut tx, reader, target).await? else { return Ok(None) };
    let before = bot_history::content(&mut tx, reader, live).await?.ok_or(BotStoreError::Corrupt)?;
    let (mut after, mut link_refused, mut approvals) = (after, false, Vec::new());
    if let Kept::Content(content) = &after {
        let texts: String = sqlx::query_scalar("SELECT texts FROM bot_versions WHERE number = $1")
            .bind(i64::try_from(target).map_err(|_| BotStoreError::Corrupt)?)
            .fetch_one(&mut *tx)
            .await?;
        approvals = bot_approval::given(&mut tx, reader.agent(), &content.digest, now).await?;
        match bot_format::read_graph_file(texts.as_bytes(), rules.allowed) {
            Ok(_) => {}
            Err(FormatError::Response(ResponseError::LinkNotAllowed)) => link_refused = true,
            // Un texte que les règles d'aujourd'hui refusent : le retour le refuserait aussi, autant le dire avant la clé.
            Err(_) => after = Kept::Unreadable,
        }
    }
    let second = bot_rules::asks(&mut tx, reader.agent(), (rules.second, older(live, target)), now).await?;
    tx.commit().await?;
    Ok(Some(Proposal { live, before, after, link_refused, second, approvals }))
}

/// Une version plus ancienne que la précédente : son retour est un changement à risque.
fn older(live: u64, target: u64) -> bool {
    target.checked_add(1) != Some(live)
}

/// origine, langues, textes, empreinte du contenu, empreinte de l'enregistrement, note, auteur, caviardée.
type Row = (String, Vec<String>, String, Vec<u8>, Vec<u8>, String, Option<String>, bool);

/// Empreintes (contenu, enregistrement, en hexadécimal) et auteur notés à l'audit ; `None` si l'audit n'en a pas une seule.
type Audited = Option<(String, String, Option<String>)>;

async fn once(
    conn: &mut PgConnection,
    editor: &CanPublishBot,
    key: BotKey<'_>,
    ask: Rollback,
    audit: Option<Audited>,
    rules: Rules<'_>,
    now: Timestamp,
) -> Result<u64, BotStoreError> {
    let op = ask.op.as_uuid().to_string();
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    let live: Option<i64> =
        sqlx::query_scalar("SELECT version FROM bot_live WHERE id = 1 FOR UPDATE").fetch_one(&mut *tx).await?;
    let used: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bot_versions WHERE op_id = $1::uuid)")
        .bind(&op)
        .fetch_one(&mut *tx)
        .await?;
    if used {
        return Err(BotStoreError::Conflict);
    }
    let (Some(live), true) = (live, has_version(&mut tx).await?) else { return Err(BotStoreError::NoVersion) };
    if number_u64(live)? != ask.live {
        return Err(BotStoreError::Changed);
    }
    let target = i64::try_from(ask.target).map_err(|_| BotStoreError::NoVersion)?;
    if !(1..live).contains(&target) {
        return Err(BotStoreError::NoVersion);
    }
    let row: Row = sqlx::query_as(
        "SELECT origin, languages, texts, content_digest, record_digest, note, author_id::text,
                redacted_at IS NOT NULL FROM bot_versions WHERE number = $1",
    )
    .bind(target)
    .fetch_one(&mut *tx)
    .await?;
    // Ce que valent les changements en attente sans leurs gestes : la dernière version qui n'est pas un retour.
    let (served, pending, gone): (Vec<String>, String, bool) = sqlx::query_as(
        "SELECT languages, texts, redacted_at IS NOT NULL FROM bot_versions WHERE origin IN ('first', 'publish') ORDER BY number DESC LIMIT 1",
    )
    .fetch_one(&mut *tx)
    .await?;
    let (origin, languages, texts, content, record, note, author, redacted) = row;
    if redacted {
        return Err(BotStoreError::Redacted);
    }
    // L'ancienne version telle que sa mise en ligne l'a enregistrée : une ligne réécrite en base n'est pas remise.
    let codes: Vec<&str> = languages.iter().map(String::as_str).collect();
    let digest = content_of(&codes, texts.as_bytes());
    if digest.as_bytes().as_slice() != content.as_slice()
        || record_digest(target, &origin, &digest, &note).as_slice() != record.as_slice()
    {
        return Err(BotStoreError::Corrupt);
    }
    // Ligne réécrite avec des empreintes recalculées : l'audit de sa mise en ligne garde les vraies.
    let hex = |bytes: &[u8]| data_encoding::HEXLOWER.encode(bytes);
    if audit.is_some_and(|audit| audit != Some((hex(&content), hex(&record), author))) {
        return Err(BotStoreError::Corrupt);
    }
    if digest != ask.seen {
        return Err(BotStoreError::Changed);
    }
    // La version précédente se remet seul (urgence, BOT §7), sauf si l'accord est toujours demandé.
    let risky = older(number_u64(live)?, ask.target);
    let approver = if bot_rules::asks(&mut tx, editor.agent(), (rules.second, risky), now).await? {
        Some(bot_approval::second_person(&mut tx, editor.agent(), &digest, now).await?)
    } else {
        None
    };
    bot_key::require(&mut tx, editor.agent(), key, (Right::PublishBot, ReauthPurpose::BotRollback(digest)), now)
        .await?;
    match bot_format::read_graph_file(texts.as_bytes(), rules.allowed) {
        Ok(_) => {}
        Err(FormatError::Response(ResponseError::LinkNotAllowed)) => return Err(BotStoreError::LinkRefused),
        Err(_) => return Err(BotStoreError::Corrupt),
    }
    quota(&mut tx, editor.agent(), &["rollback"], limits::BOT_ROLLBACK_PER_DAY_MAX, now).await?;
    let restored = Content::read(languages.clone(), texts.as_bytes())?;
    // Dernière mise en ligne caviardée : les changements en attente la remplacent, gestes compris. Un geste voulu est
    // alors marqué lui aussi et se confirme ; rien de ce qu'elle a laissé en attente ne repart sans être vu.
    let pending = if gone {
        waiting(&mut tx, served, bot::cited(&restored.graph)).await?
    } else {
        Content::read(served, pending.as_bytes())?
    };
    let quit = |aside: &Content| -> Result<Vec<Mark>, BotStoreError> {
        let mut all = self::marks(&restored, aside)?;
        let added = added_labels(&restored.graph, &aside.graph)?;
        all.extend(added.into_iter().filter(|mark| !all.contains(mark)).collect::<Vec<_>>());
        Ok(all)
    };
    let mut marks = quit(&pending)?;
    // Une correction ou un retrait mis en ligne seul depuis cette mise en ligne : ce que le retour en écarte se marque aussi.
    let alone: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM bot_versions WHERE origin IN ('fix', 'withdraw')
           AND number > (SELECT max(number) FROM bot_versions WHERE origin IN ('first', 'publish')))",
    )
    .fetch_one(&mut *tx)
    .await?;
    // Un bloc que les changements en attente ont tel que le retour le remet : rien de lui n'est écarté (sujet retiré, puis rendu).
    let draft = bot::draft(&mut tx).await?;
    let given_back = |id: Option<i64>| {
        let kind = |graph: &Graph| {
            graph
                .flows()
                .iter()
                .flat_map(|f| &f.blocks)
                .find(|b| Some(i64::from(b.id.get())) == id)
                .map(|b| b.kind.clone())
        };
        draft.as_ref().and_then(|draft| kind(draft.graph())).is_some_and(|now| Some(now) == kind(&restored.graph))
    };
    if alone {
        for mark in quit(&content_at(&mut tx, None).await?)? {
            if !given_back(mark.block) && !marks.contains(&mark) {
                marks.push(mark);
            }
        }
    }
    let new = NewVersion {
        origin: "rollback",
        author: Some(editor.agent()),
        op: Some(op),
        approver,
        note: ask.note.as_str(),
    };
    let number = write_version(&mut tx, new, &Stored { languages, texts }, &digest, now).await?;
    // Les nouvelles marques remplacent les anciennes, sauf celle d'une réponse que l'un des deux contenus ne montre pas :
    // elle n'a pas pu être comparée, et reste avec son retour.
    let hidden = |response: &str, lang: &str| [&restored, &pending].iter().any(|c| c.text(response, lang).is_none());
    let again = |d: &Discarded| marks.iter().any(|m| same(d, m));
    let kept: Vec<i64> = discarded(&mut tx)
        .await?
        .iter()
        .filter(|d| {
            // Avec une correction seule, un ancien retour peut avoir écarté ce que les deux contenus ci-dessus n'ont plus.
            let unseen = matches!((&d.response, &d.lang), (Some(response), Some(lang)) if hidden(response, lang));
            ((alone && !(d.change == "kind" && given_back(d.block))) || unseen) && !again(d)
        })
        .map(|d| d.id)
        .collect();
    sqlx::query("DELETE FROM bot_discarded WHERE id <> ALL($1)").bind(kept).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO bot_discarded (version, change, flow, block, place, button, response_id, lang)
         SELECT $1, change, flow, block, place, button, response_id::uuid, lang
         FROM unnest($2::text[], $3::bigint[], $4::bigint[], $5::text[], $6::smallint[], $7::text[], $8::text[])
              WITH ORDINALITY AS m(change, flow, block, place, button, response_id, lang, i)
         ORDER BY i",
    )
    .bind(number)
    .bind(marks.iter().map(|m| m.change).collect::<Vec<_>>())
    .bind(marks.iter().map(|m| m.flow).collect::<Vec<_>>())
    .bind(marks.iter().map(|m| m.block).collect::<Vec<_>>())
    .bind(marks.iter().map(|m| m.place).collect::<Vec<_>>())
    .bind(marks.iter().map(|m| m.button).collect::<Vec<_>>())
    .bind(marks.iter().map(|m| m.response.clone()).collect::<Vec<_>>())
    .bind(marks.iter().map(|m| m.lang.clone()).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    number_u64(number)
}

/// Un écart encore marqué : codes et identifiants, jamais de texte. `id` ne sert qu'à le confirmer.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Discarded {
    pub id: i64,
    /// La version créée par le retour.
    pub version: i64,
    pub change: String,
    pub flow: Option<i64>,
    pub block: Option<i64>,
    pub place: Option<String>,
    /// Rang du bouton dont le libellé diffère, à partir de 0.
    pub button: Option<i16>,
    pub response: Option<String>,
    pub lang: Option<String>,
}

/// Sortes d'écart et places d'un texte : les listes des CHECK de la migration 0132.
const CHANGES: [&str; 13] = [
    "flow_added",
    "flow_removed",
    "flow_moved",
    "flow_name",
    "flow_kind",
    "block_order",
    "block_added",
    "block_removed",
    "kind",
    "links",
    "text",
    "response",
    "language",
];
const PLACES: [&str; 2] = ["block", "button"];

impl Discarded {
    /// Ce que l'audit garde de l'écart : codes et identifiants.
    fn details(&self) -> Result<Vec<(&'static str, AuditValue)>, BotStoreError> {
        let code = |list: &[&'static str], text: &str| {
            let known = list.iter().find(|c| **c == text).ok_or(BotStoreError::Corrupt)?;
            AuditCode::from_static(known).map(AuditValue::Code).map_err(|_| BotStoreError::Corrupt)
        };
        let mut out = vec![
            ("version", AuditValue::Int(self.version)),
            ("mark", AuditValue::Int(self.id)),
            ("change", code(&CHANGES, &self.change)?),
        ];
        out.extend(self.flow.map(|flow| ("flow", AuditValue::Int(flow))));
        out.extend(self.block.map(|block| ("block", AuditValue::Int(block))));
        if let Some(place) = &self.place {
            out.push(("place", code(&PLACES, place)?));
        }
        out.extend(self.button.map(|button| ("button", AuditValue::Int(i64::from(button)))));
        if let Some(response) = &self.response {
            let id = ResponseId::parse(response).map_err(|_| BotStoreError::Corrupt)?;
            out.push(("response", AuditValue::Id(id.as_uuid())));
        }
        if let Some(lang) = &self.lang {
            out.push(("lang", AuditValue::Lang(Locale::parse(lang).map_err(|_| BotStoreError::Corrupt)?)));
        }
        Ok(out)
    }
}

/// Les écarts marqués par le dernier retour et pas encore confirmés, dans leur ordre ; un écart déjà annulé y reste
/// jusqu'à la mise en ligne, qui ne le compte pas.
pub async fn discarded(conn: &mut PgConnection) -> Result<Vec<Discarded>, BotStoreError> {
    Ok(sqlx::query_as(
        "SELECT id, version, change, flow, block, place, button, response_id::text AS response, lang FROM bot_discarded ORDER BY id",
    )
    .fetch_all(conn)
    .await?)
}

/// Confirme un écart vu avec les changements en attente à la révision `seen` : il pourra repartir en ligne malgré le
/// retour. Un par un, avec une ligne d'audit qui le nomme. `Conflict` si un geste a eu lieu depuis, ou si l'écart n'est
/// plus marqué (déjà confirmé, ou remplacé par un autre retour, qui donne d'autres numéros).
pub async fn confirm(
    conn: &mut PgConnection,
    editor: &CanPublishBot,
    key: BotKey<'_>,
    id: i64,
    seen: u64,
    now: Timestamp,
) -> Result<(), BotStoreError> {
    let mut tx = conn.begin().await?;
    // Mêmes verrous que la mise en ligne, dans le même ordre : ni elle, ni un retour, ni un geste ne passe pendant.
    locked(&mut tx).await?;
    if draft_locked(&mut tx).await?.revision() != seen {
        return Err(BotStoreError::Conflict);
    }
    let purpose = (Right::PublishBot, ReauthPurpose::BotConfirm { mark: id, revision: seen });
    bot_key::require(&mut tx, editor.agent(), key, purpose, now).await?;
    let gone: Discarded = sqlx::query_as(
        "DELETE FROM bot_discarded WHERE id = $1
         RETURNING id, version, change, flow, block, place, button, response_id::text AS response, lang",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(BotStoreError::Conflict)?;
    record(&mut tx, AuditActor::Agent(editor.agent()), "bot.discarded.confirmed", gone.details()?).await?;
    tx.commit().await?;
    Ok(())
}

/// Annule un écart : l'élément reprend, dans les changements en attente lus à la révision `seen`, la valeur de la version
/// en ligne. Un seul geste, journalisé comme les autres ; la marque reste jusqu'à la mise en ligne, qui ne la compte
/// plus. Une sorte de bloc ou un nombre de sorties changés reprennent tout le bloc, textes compris. `NoUndo` pour le
/// texte d'une réponse ([`undo_response`]), pour une langue (la servir ou non à la mise en ligne l'annule), ou si un autre écart est à annuler d'abord.
pub async fn undo(
    conn: &mut PgConnection,
    editor: &CanEditBot,
    op: BotOpId,
    id: i64,
    seen: u64,
    now: Timestamp,
) -> Result<GraphDraft, BotStoreError> {
    let mut tx = conn.begin().await?;
    // Mêmes verrous que `confirm`, dans le même ordre.
    locked(&mut tx).await?;
    let draft = draft_locked(&mut tx).await?;
    // Rejeu (réponse perdue) : le même auteur a déjà fait ce geste depuis cette révision.
    let done: Option<(i64, String)> =
        sqlx::query_as("SELECT revision, author_id::text FROM bot_draft_ops WHERE op_id = $1::uuid")
            .bind(op.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
    if let Some((revision, author)) = done {
        let same = number_u64(revision)?.checked_sub(1) == Some(seen) && author == editor.agent().as_uuid().to_string();
        return if same { Ok(draft) } else { Err(BotStoreError::Conflict) };
    }
    if draft.revision() != seen {
        return Err(BotStoreError::Conflict);
    }
    let gone = discarded(&mut tx).await?.into_iter().find(|d| d.id == id).ok_or(BotStoreError::Conflict)?;
    let live = content_at(&mut tx, None).await?.graph;
    // L'écart tel qu'il est aujourd'hui : déjà revenu à la valeur en ligne, il n'y a rien à faire.
    let change = compare(&live, draft.graph())
        .into_iter()
        .find(|c| mark(*c).is_ok_and(|m| same(&gone, &m)))
        .ok_or(BotStoreError::NoUndo)?;
    if let GraphChange::Kind(block) = change
        && live.flows().iter().flat_map(|f| &f.blocks).any(|b| b.id == block && b.kind == BlockKind::Team)
    {
        return withdrawn(tx, editor, op, (&draft, block), now).await;
    }
    let back = graph::undo(&live, draft.graph(), change).ok_or(BotStoreError::NoUndo)?;
    // Refusé par le domaine : un autre écart est à annuler d'abord.
    let after = applied(&mut tx, editor, op, seen, back, now).await.map_err(|e| match e {
        BotStoreError::Edit(_) => BotStoreError::NoUndo,
        other => other,
    })?;
    tx.commit().await?;
    Ok(after)
}

/// Un sujet qui mène à l'équipe en ligne est retiré des changements en attente aussi, avec les blocs où il était seul à mener.
async fn withdrawn(
    mut tx: Transaction<'_, Postgres>,
    editor: &CanEditBot,
    op: BotOpId,
    (draft, block): (&GraphDraft, BlockId),
    now: Timestamp,
) -> Result<GraphDraft, BotStoreError> {
    let graph = graph::withdraw(draft.graph(), block).ok_or(BotStoreError::NoUndo)?;
    let revision = draft.revision().checked_add(1).ok_or(BotStoreError::Corrupt)?;
    let after = GraphDraft::new(graph, revision, draft.next_block(), draft.next_flow()).map_err(BotStoreError::Edit)?;
    let (code, target) = ("set_block", Some(i64::from(block.get())));
    let step = Step { author: editor.agent(), op, revision: 0, code, target, file: None, previous: None, now };
    bot::replace(&mut tx, (draft, &after), step).await?;
    tx.commit().await?;
    Ok(after)
}

/// Vrai si l'écart `m` vise le même élément que la marque `d`.
fn same(d: &Discarded, m: &Mark) -> bool {
    m.change == d.change
        && (m.flow, m.block, m.button) == (d.flow, d.block, d.button)
        && m.place == d.place.as_deref()
        && m.response == d.response
        && m.lang == d.lang
}

/// Annule l'écart d'une réponse : son texte de la version en ligne (de la version du retour si elle ne le cite plus)
/// revient dans la bibliothèque, par une nouvelle révision (texte d'email gardé), avec les droits et l'audit de la bibliothèque. `NoUndo` pour un autre écart, ou si le texte y est
/// déjà (rejeu compris) ; `Conflict` si l'écart n'est plus marqué ; refus de la
/// bibliothèque si la révision `seen` montrée n'est plus la dernière dans cette langue ; `LinkRefused` si un lien est sorti de la liste.
pub async fn undo_response(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: i64,
    seen: u32,
    allowed: &AllowedLinks,
    now: Timestamp,
) -> Result<u32, BotStoreError> {
    let gone = discarded(conn).await?.into_iter().find(|d| d.id == id).ok_or(BotStoreError::Conflict)?;
    let (Some(response), Some(lang)) = (&gone.response, &gone.lang) else { return Err(BotStoreError::NoUndo) };
    let (live, back) = (content_at(conn, None).await?, back_at(conn, gone.version).await?);
    let back = back.as_ref().and_then(|c| c.text(response, lang));
    let text = live.text(response, lang).or(back).ok_or(BotStoreError::NoUndo)?;
    let text = ResponseText::parse(text, TextKind::Common, allowed).map_err(|e| match e {
        ResponseError::LinkNotAllowed => BotStoreError::LinkRefused,
        _ => BotStoreError::Corrupt,
    })?;
    let id = ResponseId::parse(response).map_err(|_| BotStoreError::Corrupt)?;
    let lang = Locale::parse(lang).map_err(|_| BotStoreError::Corrupt)?;
    let done =
        responses::restore_common(conn, editor, id, lang, seen, text, now).await.map_err(BotStoreError::Response)?;
    done.ok_or(BotStoreError::NoUndo)
}

/// Une version relue pour être comparée : langues servies, graphe, textes des réponses.
struct Content {
    languages: Vec<String>,
    graph: Graph,
    responses: Vec<RawResponse>,
}

impl Content {
    fn read(languages: Vec<String>, texts: &[u8]) -> Result<Self, BotStoreError> {
        let (graph, responses, _) = bot_format::read_graph_for_compare(texts).map_err(|_| BotStoreError::Corrupt)?;
        Ok(Self { languages, graph, responses })
    }

    /// Texte d'une réponse citée dans une langue.
    fn text(&self, response: &str, lang: &str) -> Option<&str> {
        let (_, texts) = self.responses.iter().find(|(id, _)| id.as_uuid().to_string() == response)?;
        texts.iter().find(|(l, _)| l == lang).map(|(_, text)| text.as_str())
    }
}

/// Les changements en attente comme un contenu : leur graphe et les derniers textes de la bibliothèque, dans les langues
/// `served`. Les réponses `others`, que seule la version remise cite, comptent aussi : reliée plus tard, elle repartirait sans marque.
async fn waiting(
    tx: &mut PgConnection,
    served: Vec<String>,
    others: Vec<ResponseId>,
) -> Result<Content, BotStoreError> {
    let draft = bot::draft(tx).await?.ok_or(BotStoreError::NoDraft)?;
    let mut ids = bot::cited(draft.graph());
    ids.extend(others);
    ids.sort_unstable();
    ids.dedup();
    let held = responses::read(tx, &ids).await.map_err(BotStoreError::Response)?;
    let texts = |r: &responses::Response| -> Vec<(String, String)> {
        let kept = r.revisions.iter().filter(|t| served.iter().any(|l| l == t.lang.as_str()));
        kept.map(|t| (t.lang.as_str().to_owned(), t.translation.common().authored())).collect()
    };
    let responses = held.iter().map(|r| (r.id, texts(r))).collect();
    Ok(Content { languages: served, graph: draft.graph().clone(), responses })
}

/// Le contenu de la version d'un retour ; `None` si elle est caviardée depuis.
async fn back_at(conn: &mut PgConnection, number: i64) -> Result<Option<Content>, BotStoreError> {
    match content_at(conn, Some(number)).await {
        Ok(content) => Ok(Some(content)),
        Err(BotStoreError::Redacted) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Le graphe de la version en ligne ; `Redacted` si elle est caviardée.
pub(crate) async fn live_graph(conn: &mut PgConnection) -> Result<Graph, BotStoreError> {
    Ok(content_at(conn, None).await?.graph)
}

/// Le contenu de la version `number`, ou de celle en ligne ; `Redacted` si elle est caviardée.
async fn content_at(conn: &mut PgConnection, number: Option<i64>) -> Result<Content, BotStoreError> {
    let (languages, texts, redacted): (Vec<String>, String, bool) = sqlx::query_as(
        "SELECT languages, texts, redacted_at IS NOT NULL FROM bot_versions
         WHERE number = coalesce($1, (SELECT version FROM bot_live WHERE id = 1))",
    )
    .bind(number)
    .fetch_one(conn)
    .await?;
    if redacted { Err(BotStoreError::Redacted) } else { Content::read(languages, texts.as_bytes()) }
}

/// Refuse (`Discarded`) si le futur contenu remettrait en ligne un écart encore marqué. Un écart dont l'élément a
/// exactement la valeur de la version en ligne est annulé ; toute autre valeur, même corrigée, attend une confirmation :
/// elle a pu être écrite avant le retour, à partir du texte fautif. Rend les marques à garder après la mise en ligne :
/// celles d'un texte de réponse que ce contenu ne montre pas, et qui reviendrait sinon sans confirmation le jour où la
/// réponse est citée de nouveau ; il se compare alors à la version de son retour.
pub(crate) async fn kept_marks(
    tx: &mut Transaction<'_, Postgres>,
    languages: &[String],
    next: &[u8],
) -> Result<Vec<i64>, BotStoreError> {
    let left = discarded(tx).await?;
    if left.is_empty() {
        return Ok(Vec::new());
    }
    let next = Content::read(languages.to_vec(), next)?;
    let mut kept = Vec::new();
    for (d, fate) in judged(tx, left, &next).await? {
        match fate {
            Fate::Blocks { .. } => return Err(BotStoreError::Discarded),
            Fate::Hidden => kept.push(d.id),
            Fate::Undone => {}
        }
    }
    Ok(kept)
}

/// Ce que devient une marque si ce contenu part en ligne.
enum Fate {
    /// L'écart repartirait : à annuler ou à confirmer d'abord. `undo` : il y a un contenu en ligne à reprendre.
    Blocks {
        undo: bool,
    },
    /// Texte de réponse que ce contenu ne montre pas : la marque attend.
    Hidden,
    Undone,
}

async fn judged(
    tx: &mut PgConnection,
    left: Vec<Discarded>,
    next: &Content,
) -> Result<Vec<(Discarded, Fate)>, BotStoreError> {
    let live = content_at(tx, None).await?;
    // Presque toujours un seul retour ; une marque gardée peut venir d'un retour plus ancien.
    let mut backs: BTreeMap<i64, Option<Content>> = BTreeMap::new();
    for d in left.iter().filter(|d| d.response.is_some()) {
        if let Entry::Vacant(slot) = backs.entry(d.version) {
            slot.insert(back_at(tx, d.version).await?);
        }
    }
    let changes = marks(&live, next)?;
    let aside = set_aside(tx, &left).await?;
    let moved = |d: &Discarded| {
        let block = d.block.and_then(|id| u32::try_from(id).ok()).and_then(|id| BlockId::new(id).ok());
        block.is_some_and(|block| elsewhere(&live.graph, &next.graph, block))
    };
    let fate = |d: &Discarded| {
        if let (Some(response), Some(lang)) = (&d.response, &d.lang) {
            let Some(text) = next.text(response, lang) else { return Fate::Hidden };
            let back = || backs.get(&d.version)?.as_ref()?.text(response, lang);
            let place = live.text(response, lang).or_else(back);
            return if Some(text) == place { Fate::Undone } else { Fate::Blocks { undo: place.is_some() } };
        }
        if moved(d) {
            return Fate::Blocks { undo: false };
        }
        // Le même écart, et non un autre qui a depuis remanié son bloc : [`undo`] ne reprend que lui.
        let undo = changes.iter().any(|m| same(d, m));
        let holds = |m: &Mark| still(d, m) || relabelled(d, m, (&live.graph, &next.graph), aside.get(&d.version));
        if changes.iter().any(holds) { Fate::Blocks { undo } } else { Fate::Undone }
    };
    Ok(left.into_iter().map(|d| (fate(&d), d)).map(|(fate, d)| (d, fate)).collect())
}

/// Ce que le retour de la marque a quitté : la dernière mise en ligne, que valaient les changements en attente, et la version
/// alors en ligne (une correction seule, ou un autre retour). Lu seulement pour un libellé de bouton ; `None` : caviardé, ou illisible.
async fn set_aside(
    tx: &mut PgConnection,
    left: &[Discarded],
) -> Result<BTreeMap<i64, [Option<Content>; 2]>, BotStoreError> {
    let mut out = BTreeMap::new();
    for d in left.iter().filter(|d| d.button.is_some()) {
        if out.contains_key(&d.version) {
            continue;
        }
        let published: Option<i64> = sqlx::query_scalar(
            "SELECT max(number) FROM bot_versions WHERE origin IN ('first', 'publish') AND number < $1",
        )
        .bind(d.version)
        .fetch_one(&mut *tx)
        .await?;
        let mut left = [None, None];
        for (slot, number) in left.iter_mut().zip([published, d.version.checked_sub(1)]) {
            let Some(number) = number else { continue };
            *slot = match content_at(tx, Some(number)).await {
                Ok(content) => Some(content),
                Err(BotStoreError::Redacted | BotStoreError::Corrupt) => None,
                Err(error) => return Err(error),
            };
        }
        out.insert(d.version, left);
    }
    Ok(out)
}

/// Le bouton ajouté par ce que le retour écarte n'a pas de rang dans la version remise, et la marque `links` ne dit rien de
/// son libellé : il a sa marque, une par langue, au rang le plus proche.
fn added_labels(restored: &Graph, aside: &Graph) -> Result<Vec<Mark>, BotStoreError> {
    let mut out = Vec::new();
    for (flow, old) in restored.flows().iter().flat_map(|f| f.blocks.iter().map(move |b| (f.id, b))) {
        let home = aside.flows().iter().find(|f| f.id == flow);
        let Some(new) = home.and_then(|f| f.blocks.iter().find(|b| b.id == old.id)) else { continue };
        let (was, is) = (old.kind.buttons(), new.kind.buttons());
        // D'une autre sorte, le bloc est marqué en entier.
        let Some(last) = was.len().checked_sub(1) else { continue };
        let known = became(was, is);
        for (rank, button) in is.iter().enumerate().filter(|(rank, _)| !known.contains(rank)) {
            for (locale, _) in button.label.entries() {
                let at = TextOf::Button(rank.min(last));
                let mark = mark(GraphChange::Text { block: old.id, at, locale: *locale })?;
                if !out.contains(&mark) {
                    out.push(mark);
                }
            }
        }
    }
    Ok(out)
}

/// Vrai si l'écart `m` peut être le libellé fautif de la marque `d`, passé à un autre bouton du même bloc : il est l'un des
/// libellés écartés. Quand le nombre de boutons avait changé, ou que le contenu écarté ne se lit plus, rien ne dit quel
/// bouton avait été réécrit : tout libellé différent retient la marque.
fn relabelled(d: &Discarded, m: &Mark, (live, next): (&Graph, &Graph), aside: Option<&[Option<Content>; 2]>) -> bool {
    let (Some(_), Some(rank), true) = (d.button, m.button, (d.block, &d.lang) == (m.block, &m.lang)) else {
        return false;
    };
    let buttons = |graph: &Graph| -> Vec<Option<String>> {
        let blocks = graph.flows().iter().flat_map(|f| &f.blocks);
        let found = blocks.filter(|b| Some(i64::from(b.id.get())) == d.block).flat_map(|b| b.kind.buttons());
        let label = |b: &Button| {
            let texts = b.label.entries().iter();
            texts.clone().find(|(l, _)| Some(l.as_str()) == d.lang.as_deref()).map(|(_, t)| t.as_str().to_owned())
        };
        found.map(label).collect()
    };
    let (kept, now) = (buttons(live), buttons(next));
    let said = usize::try_from(rank).ok().and_then(|rank| now.get(rank));
    aside.into_iter().flatten().any(|content| {
        let Some(content) = content else { return true };
        let was = buttons(&content.graph);
        was.len() != kept.len() || said.is_some_and(|said| said.is_some() && was.contains(said))
    })
}

/// Vrai si ce bloc part en ligne dans un autre parcours que celui de la version en ligne, ou dans un parcours neuf (P5-T7l). La
/// comparaison ne dit alors que « retiré » et « parcours ajouté » : ce qu'il porte ne se juge plus, donc se confirme.
fn elsewhere(live: &Graph, next: &Graph, block: BlockId) -> bool {
    let home = |graph: &Graph| {
        let holds = |flow: &&Flow| flow.blocks.iter().any(|b| b.id == block);
        graph.flows().iter().find(holds).map(|flow| flow.id)
    };
    let Some(there) = home(next) else { return false };
    home(live).map_or_else(|| live.flows().iter().all(|flow| flow.id != there), |here| here != there)
}

/// Un écart qui bloque la prochaine mise en ligne (P5-T6d).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub mark: Discarded,
    /// Il y a un contenu en ligne à reprendre pour cet écart ([`undo`], [`undo_response`]) ; sinon, il se confirme ou se
    /// corrige dans l'éditeur.
    pub undo: bool,
    /// Pour le texte d'une réponse : sa dernière révision dans cette langue, celle que [`undo_response`] remplace.
    pub revision: Option<u32>,
}

/// Les écarts à annuler ou à confirmer pour que les changements en attente partent en ligne dans ces langues : ceux que la
/// mise en ligne refuserait.
pub(crate) async fn blocking(tx: &mut PgConnection, languages: &[Locale]) -> Result<Vec<Waiting>, BotStoreError> {
    let left = discarded(tx).await?;
    if left.is_empty() {
        return Ok(Vec::new());
    }
    let served = languages.iter().map(|l| l.as_str().to_owned()).collect();
    let next = waiting(tx, served, Vec::new()).await?;
    let judged = judged(tx, left, &next).await?;
    let blocks = judged.into_iter().filter_map(|(mark, fate)| match fate {
        Fate::Blocks { undo } => Some((mark, undo)),
        Fate::Hidden | Fate::Undone => None,
    });
    let marks: Vec<(Discarded, bool)> = blocks.collect();
    let ids = marks.iter().filter_map(|(m, _)| m.response.as_deref()).map(ResponseId::parse);
    let ids = ids.collect::<Result<Vec<_>, _>>().map_err(|_| BotStoreError::Corrupt)?;
    let held = responses::read(tx, &ids).await.map_err(BotStoreError::Response)?;
    let revision = |mark: &Discarded| {
        let response = held.iter().find(|r| mark.response.as_deref() == Some(r.id.as_uuid().to_string().as_str()))?;
        response.revisions.iter().find(|r| mark.lang.as_deref() == Some(r.lang.as_str())).map(|r| r.revision)
    };
    Ok(marks.into_iter().map(|(mark, undo)| Waiting { revision: revision(&mark), undo, mark }).collect())
}

/// Vrai si l'écart `m` du futur contenu garde active la marque `d` : le même écart, ou, sur le même bloc, un changement
/// de sorte ou de sorties d'un côté ou de l'autre. Un texte se compare par sorte de bloc et par rang de bouton : quand
/// ils changent, le texte fautif peut rester sans que le même écart se voie. Retirer le bloc, lui, suffit.
fn still(d: &Discarded, m: &Mark) -> bool {
    let reshaped = |change: &str| matches!(change, "kind" | "links");
    let same_block = d.block.is_some() && m.block == d.block && m.change != "block_removed";
    same(d, m) || same_block && (reshaped(m.change) || reshaped(&d.change))
}

/// Un écart écarté par le retour : codes et identifiants, jamais de texte.
#[derive(Default, PartialEq, Eq)]
struct Mark {
    change: &'static str,
    flow: Option<i64>,
    block: Option<i64>,
    place: Option<&'static str>,
    button: Option<i16>,
    response: Option<String>,
    lang: Option<String>,
}

/// Les écarts de la version remise (`restored`) au contenu des changements en attente sans leurs gestes (`pending`) :
/// ceux du graphe, chaque langue servie d'un seul côté, puis chaque texte de réponse citée par les deux qui diffère dans
/// une langue. Les liens ne sont pas relus : ce contenu peut en citer un sorti de la liste, et c'est souvent la raison du
/// retour.
fn marks(restored: &Content, pending: &Content) -> Result<Vec<Mark>, BotStoreError> {
    let (old, new) = (&restored.responses, &pending.responses);
    let mut out: Vec<Mark> =
        compare(&restored.graph, &pending.graph).into_iter().map(mark).collect::<Result<_, _>>()?;
    let only = |a: &Content, b: &Content| -> Vec<String> {
        a.languages.iter().filter(|l| !b.languages.contains(l)).cloned().collect()
    };
    for lang in only(pending, restored).into_iter().chain(only(restored, pending)) {
        out.push(Mark { change: "language", lang: Some(lang), ..Mark::default() });
    }
    for (id, texts) in new {
        let Some((_, kept)) = old.iter().find(|(o, _)| o == id) else { continue };
        let mut langs: Vec<&String> = texts.iter().chain(kept).map(|(l, _)| l).collect();
        langs.sort();
        langs.dedup();
        let text =
            |list: &[(String, String)], lang: &String| list.iter().find(|(l, _)| l == lang).map(|(_, t)| t.clone());
        for lang in langs.into_iter().filter(|l| text(texts, l) != text(kept, l)) {
            out.push(Mark {
                change: "response",
                response: Some(id.as_uuid().to_string()),
                lang: Some(lang.clone()),
                ..Mark::default()
            });
        }
    }
    Ok(out)
}

/// Un écart de graphe en code et identifiants.
fn mark(change: GraphChange) -> Result<Mark, BotStoreError> {
    let flow = |change, id: FlowId| Ok(Mark { change, flow: Some(i64::from(id.get())), ..Mark::default() });
    let block = |change, id: BlockId| Ok(Mark { change, block: Some(i64::from(id.get())), ..Mark::default() });
    match change {
        GraphChange::FlowAdded(id) => flow("flow_added", id),
        GraphChange::FlowRemoved(id) => flow("flow_removed", id),
        GraphChange::FlowMoved(id) => flow("flow_moved", id),
        GraphChange::FlowName(id) => flow("flow_name", id),
        GraphChange::FlowKind(id) => flow("flow_kind", id),
        GraphChange::BlockOrder(id) => flow("block_order", id),
        GraphChange::BlockAdded(id) => block("block_added", id),
        GraphChange::BlockRemoved(id) => block("block_removed", id),
        GraphChange::Kind(id) => block("kind", id),
        GraphChange::Links(id) => block("links", id),
        GraphChange::Text { block, at, locale } => {
            let (place, button) = match at {
                TextOf::Block => ("block", None),
                TextOf::Button(rank) => ("button", Some(i16::try_from(rank).map_err(|_| BotStoreError::Corrupt)?)),
            };
            Ok(Mark {
                change: "text",
                block: Some(i64::from(block.get())),
                place: Some(place),
                button,
                lang: Some(locale.as_str().to_owned()),
                ..Mark::default()
            })
        }
    }
}
