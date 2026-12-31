//! P6-T2a : sources de l'IA cherchées dans la bibliothèque de réponses (AI §3). Données inventées.

use std::time::{Duration, Instant};

use domain::authz::{CanEditSharedResponses, can_edit_shared_responses};
use domain::response::{AllowedLinks, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use domain::rights::{Extra, Extras};
use domain::role::Role;
use domain::source::{QuestionWords, Source, SourceId};
use domain::{AgentId, Locale, ResponseId, Timestamp, limits};
use sqlx::{PgConnection, PgPool};
use store::responses::{self, Editor, NewResponse, ResponseState, Revise};
use store::sources;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000;

fn at(seconds: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + seconds * 1_000_000)?)
}

fn locale(code: &str) -> R<Locale> {
    Ok(Locale::parse(code)?)
}

/// Un agent qui gère les réponses partagées.
async fn kb(pool: &PgPool) -> R<CanEditSharedResponses> {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'kb@example.org', 'A', 'agent')")
        .bind(KB)
        .execute(pool)
        .await?;
    let extras = Extras::from_list(&[Extra::SharedMacros]);
    Ok(can_edit_shared_responses(&testkit::active_principal_with(AgentId::parse(KB)?, Role::Agent, extras)?)?)
}

fn translation(common: &str) -> R<Translation> {
    let allowed = AllowedLinks::parse(&["example.org/aide"])?;
    Ok(Translation::new(ResponseText::parse(common, TextKind::Common, &allowed)?, None)?)
}

struct Library<'a> {
    pool: &'a PgPool,
    kb: CanEditSharedResponses,
}

impl Library<'_> {
    async fn add(&self, scope: ResponseScope, origin: &str, title: &str, text: &str, seconds: i64) -> R<ResponseId> {
        let new = NewResponse {
            title: ResponseTitle::parse(title)?,
            scope,
            official: false,
            origin: locale(origin)?,
            original: translation(text)?,
        };
        let mut conn = self.pool.acquire().await?;
        Ok(responses::create(&mut conn, Editor::Kb(&self.kb), &new, at(seconds)?).await?)
    }

    async fn public(&self, title: &str, text: &str) -> R<ResponseId> {
        self.add(ResponseScope::Public, "fr", title, text, 0).await
    }

    /// Nouvelle révision : `source` est la révision de l'original traduite (`None` pour l'original).
    async fn revise(
        &self,
        id: ResponseId,
        lang: &str,
        (expected, source): (Option<u32>, Option<u32>),
        title: Option<&str>,
        text: &str,
    ) -> R {
        let change = Revise {
            lang: locale(lang)?,
            expected,
            translation: translation(text)?,
            source_revision: source,
            passage_sources: None,
            title: title.map(ResponseTitle::parse).transpose()?,
        };
        let mut conn = self.pool.acquire().await?;
        responses::revise(&mut conn, Editor::Kb(&self.kb), id, &change, at(1)?).await?;
        Ok(())
    }

    async fn find(&self, question: &str, lang: &str) -> R<Vec<Source>> {
        find(&mut *self.pool.acquire().await?, question, lang).await
    }

    async fn ids(&self, question: &str) -> R<Vec<ResponseId>> {
        Ok(ids(&self.find(question, "fr").await?))
    }
}

async fn find(conn: &mut PgConnection, question: &str, lang: &str) -> R<Vec<Source>> {
    let words = QuestionWords::parse(question).ok_or("aucun mot utile")?;
    Ok(sources::find(conn, &words, locale(lang)?).await?)
}

fn ids(sources: &[Source]) -> Vec<ResponseId> {
    sources
        .iter()
        .filter_map(|source| match source.id() {
            SourceId::Response(id) => Some(id),
            _ => None,
        })
        .collect()
}

/// Seule une réponse publique et active est une source : ni archivée, ni réservée aux agents, ni ancienne révision, ni
/// message d'un contact.
#[tokio::test]
async fn ac_p6_t2_only_approved_responses_are_sources() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let library = Library { pool: &pool, kb: kb(&pool).await? };
    let approved = library.public("Écran noir", "Débranchez le boîtier puis rebranchez-le.").await?;
    let archived = library.public("Écran éteint", "Ancien conseil sur le boîtier.").await?;
    library.add(ResponseScope::Agents, "fr", "Écran : note interne", "Le boîtier est en stock.", 0).await?;
    let mut conn = pool.acquire().await?;
    responses::set_state(&mut conn, Editor::Kb(&library.kb), archived, ResponseState::Archived, at(2)?).await?;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Bilal') RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since, subject)
                    SELECT id, 'email', 'open', now(), 'Boîtier zigzag' FROM c RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, 'Mon boîtier zigzag' FROM v",
    )
    .execute(&pool)
    .await?;
    assert_eq!(library.ids("Le boîtier de l'écran").await?, [approved]);
    assert!(library.ids("zigzag").await?.is_empty());
    // L'ancien texte ne compte plus.
    library.revise(approved, "fr", (Some(1), None), None, "Appuyez dix secondes sur le bouton.").await?;
    assert!(library.ids("rebranchez").await?.is_empty());
    let found = library.find("bouton", "fr").await?;
    assert_eq!(ids(&found), [approved]);
    assert_eq!(found[0].text(), "Appuyez dix secondes sur le bouton.");
    Ok(())
}

/// Langue demandée si sa traduction est à jour, sinon anglais à jour, sinon l'original ; un mot trouvé dans une langue
/// donne la réponse dans une autre.
#[tokio::test]
async fn ac_p6_t2_source_language_choice() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let library = Library { pool: &pool, kb: kb(&pool).await? };
    let id = library.public("Écran noir", "Débranchez le boîtier.").await?;
    let version = async |question: &str, lang: &str| -> R<(String, String, String)> {
        let found = library.find(question, lang).await?;
        let [source] = found.as_slice() else { return Err(format!("{} sources", found.len()).into()) };
        assert_eq!(source.id(), SourceId::Response(id));
        Ok((source.lang().to_string(), source.title().to_owned(), source.text().to_owned()))
    };
    let fr = ("fr".to_owned(), "Écran noir".to_owned(), "Débranchez le boîtier.".to_owned());
    assert_eq!(version("boîtier", "ar").await?, fr, "original seul");
    library.revise(id, "en", (None, Some(1)), None, "Unplug the box.").await?;
    let en = ("en".to_owned(), "Écran noir".to_owned(), "Unplug the box.".to_owned());
    assert_eq!(version("boîtier", "ar").await?, en, "anglais, titre de l'original");
    library.revise(id, "ar", (None, Some(1)), Some("شاشة سوداء"), "افصل الجهاز.").await?;
    let ar = ("ar".to_owned(), "شاشة سوداء".to_owned(), "افصل الجهاز.".to_owned());
    assert_eq!(version("الشَّاشَة", "ar").await?, ar, "titre arabe, voyelles et article");
    assert_eq!(version("unplug", "ar").await?, ar, "trouvé en anglais, donné en arabe");
    assert_eq!(version("الجهاز", "fr").await?, fr);
    // L'original change : une traduction « à revoir » n'est plus une source, même demandée.
    library.revise(id, "fr", (Some(1), None), None, "Appuyez sur le bouton.").await?;
    let new = ("fr".to_owned(), "Écran noir".to_owned(), "Appuyez sur le bouton.".to_owned());
    assert_eq!(version("bouton", "ar").await?, new);
    library.revise(id, "en", (Some(1), Some(2)), None, "Press the button.").await?;
    assert_eq!(version("bouton", "ar").await?.0, "en", "l'arabe reste à revoir");
    Ok(())
}

#[tokio::test]
async fn ac_p6_t2_sources_ranked_and_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let library = Library { pool: &pool, kb: kb(&pool).await? };
    let mut common = Vec::new();
    for n in 0..6 {
        let text = format!("Conseil {n} pour un écran.");
        common.push(library.add(ResponseScope::Public, "fr", "Conseil", &text, n).await?);
    }
    let title = library.public("Télécommande", "Conseil sur un écran.").await?;
    let body = library.public("Autre", "Un écran sans télécommande.").await?;
    // Mot rare dans le titre, puis dans le texte, puis le mot commun, les plus récemment vérifiées d'abord.
    let found = library.ids("écran télécommande").await?;
    assert_eq!(found, [title, body, common[5], common[4], common[3]]);
    assert_eq!(found.len(), limits::AI_SOURCES_MAX);
    // À égalité, une procédure officielle passe devant.
    let mut conn = pool.acquire().await?;
    responses::set_scope(&mut conn, &library.kb, common[0], ResponseScope::Public, true, None).await?;
    assert_eq!(library.ids("conseil").await?.first(), Some(&common[0]));
    // Le repère d'un lien n'est pas du texte.
    library.public("Aide", "Voir [la page](https://example.org/aide/heure).").await?;
    assert!(library.ids("lien").await?.is_empty());
    // `%` et `_` n'existent pas dans un mot ; un mot absent ne trouve rien.
    assert!(library.ids("introuvable").await?.is_empty());
    Ok(())
}

/// Bibliothèque pleine (500 réponses, 3 langues, 10 révisions chacune) : seule la dernière révision de chaque langue est
/// normalisée (compteur d'appels de PostgreSQL, preuve qui ne dépend pas de la charge), la réponse au-delà de la borne
/// n'est pas lue, et la recherche la plus lourde (24 mots) reste rapide, avec les droits de l'application.
#[tokio::test]
async fn ac_p6_t2_sources_plan_on_full_library() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let _kb = kb(&pool).await?;
    sqlx::query(
        "WITH r AS (INSERT INTO responses (title, scope, owner_id, verified_at, created_at)
                    SELECT 'Réponse ' || translate(n::text, '0123456789', 'abcdefghij'), 'public', $1::uuid, to_timestamp(1796205600 - n), now()
                    FROM generate_series(1, $2::int + 1) AS n RETURNING id, title),
              fr AS (INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
                     SELECT id, 'fr', v, repeat('Texte de conseil pour l''écran de la mosquée. ', 20) || title || ' v' || v,
                            $1::uuid, now() FROM r CROSS JOIN generate_series(1, 10) AS v)
         INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at)
         SELECT id, lang, v, repeat('نص عن شاشة المسجد وأوقات الصلاة. ', 25) || title, v, $1::uuid, now()
         FROM r CROSS JOIN (VALUES ('ar'), ('en')) AS l(lang) CROSS JOIN generate_series(1, 10) AS v",
    )
    .bind(KB)
    .bind(i32::try_from(limits::AI_SOURCES_SCANNED_MAX)?)
    .execute(&pool)
    .await?;
    sqlx::query("VACUUM ANALYZE responses, response_revisions").execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET track_functions = 'all'").execute(&mut *conn).await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let found = find(&mut conn, "réponse faa", "ar").await?;
    assert_eq!(found.first().map(|s| (s.title(), s.lang().to_string())), Some(("Réponse faa", "ar".to_owned())));
    sqlx::query("SELECT pg_stat_force_next_flush()").execute(&mut *conn).await?;
    let calls: i64 =
        sqlx::query_scalar("SELECT pg_stat_get_function_calls('public.search_normalize(text)'::regprocedure)")
            .fetch_one(&mut *conn)
            .await?;
    // Titre et texte, trois langues, pour les seules réponses de la borne.
    assert_eq!(calls, i64::try_from(limits::AI_SOURCES_SCANNED_MAX * 3 * 2)?);
    assert!(find(&mut conn, "fab", "fr").await?.is_empty(), "au-delà de la borne");
    // Le sommaire (ADR 0029) dit aussi ce qu'il n'a pas lu. Les 101 premières ont été vérifiées à cet instant ou après.
    let all = sources::cards(&mut conn, at(60)?, None).await?;
    assert_eq!((all.cards.len(), all.stale, all.unread), (limits::AI_SOURCES_SCANNED_MAX, 0, 1));
    let since = Timestamp::from_unix_micros((1_796_205_600 - 101) * 1_000_000)?;
    let fresh = sources::cards(&mut conn, at(60)?, Some(since)).await?;
    assert_eq!((fresh.cards.len(), fresh.stale, fresh.unread), (101, limits::AI_SOURCES_SCANNED_MAX - 100, 0));
    let heavy = ('a'..='x').map(|c| format!("conseil{c}")).collect::<Vec<_>>().join(" ");
    let mut times = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        find(&mut conn, &format!("écran mosquée المسجد الصلاة {heavy}"), "fr").await?;
        times.push(start.elapsed());
    }
    times.sort_unstable();
    // Mesuré en dev à 1,2 à 1,9 s, machine chargée (0,25 s pour 100 réponses) ; marge large pour la CI.
    assert!(times[2] < Duration::from_secs(5), "médiane {:?}", times[2]);
    Ok(())
}

/// Seuil de pertinence : 30 % de la question en rareté des mots, ou 15 % avec trois mots en commun.
#[tokio::test]
async fn ac_p6_t2_weak_match_is_no_source() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let library = Library { pool: &pool, kb: kb(&pool).await? };
    let id = library.public("Écran", "Rouge vert bleu.").await?;
    // Une seule réponse : tous les mots ont la même rareté, la part est celle du nombre de mots.
    assert_eq!(library.ids("écran alpha bravo").await?, [id], "un mot sur trois");
    assert!(library.ids("écran alpha bravo delta").await?.is_empty(), "un mot sur quatre");
    assert!(library.ids("rouge vert alpha bravo delta golf hotel").await?.is_empty(), "deux mots sur sept");
    assert_eq!(
        library.ids("rouge vert bleu alpha bravo delta golf hotel india juliet kilo").await?,
        [id],
        "trois mots"
    );
    let others = "alpha bravo delta golf hotel india juliet kilo lima mike november oscar papa quebec romeo sierra";
    assert_eq!(library.ids(&format!("rouge vert bleu {others}")).await?, [id], "trois mots sur dix-neuf");
    assert!(library.ids(&format!("rouge vert bleu {others} tango uniform")).await?.is_empty(), "trois sur vingt et un");
    Ok(())
}

/// Fiches du sommaire (ADR 0029) : publiques, actives, vérifiées assez récemment, chacune dans sa langue d'origine, la plus
/// récemment vérifiée d'abord ; les dépassées sont comptées. Avec les droits de l'application.
#[tokio::test]
async fn ac_p6_t2_summary_cards_are_public_and_fresh() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let library = Library { pool: &pool, kb: kb(&pool).await? };
    let add = async |scope, lang, title, at| library.add(scope, lang, title, "Texte de la fiche.", at).await;
    let old = add(ResponseScope::Public, "fr", "Ancienne", 10).await?;
    let limit = add(ResponseScope::Public, "ar", "شاشة", 20).await?;
    let recent = add(ResponseScope::Public, "fr", "Récente", 30).await?;
    let archived = add(ResponseScope::Public, "fr", "Archivée", 40).await?;
    add(ResponseScope::Agents, "fr", "Interne", 40).await?;
    library.revise(recent, "en", (None, Some(1)), Some("Recent"), "Text.").await?;
    let mut conn = pool.acquire().await?;
    responses::set_state(&mut conn, Editor::Kb(&library.kb), archived, ResponseState::Archived, at(50)?).await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let all = sources::cards(&mut conn, at(60)?, None).await?;
    assert_eq!((ids(&all.cards), all.stale), (vec![recent, limit, old], 0));
    let fresh = sources::cards(&mut conn, at(60)?, Some(at(20)?)).await?;
    assert_eq!((ids(&fresh.cards), fresh.stale), (vec![recent, limit], 1));
    let titles: Vec<(String, &str)> = fresh.cards.iter().map(|c| (c.lang().to_string(), c.title())).collect();
    assert_eq!(titles, [("fr".to_owned(), "Récente"), ("ar".to_owned(), "شاشة")]);
    Ok(())
}

/// Fiches choisies : dans l'ordre du choix et la langue demandée ; celle qui a été archivée, réservée aux agents ou dépassée
/// depuis le sommaire manque.
#[tokio::test]
async fn ac_p6_t2_chosen_cards_checked_again() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let library = Library { pool: &pool, kb: kb(&pool).await? };
    let mut cards = Vec::new();
    for n in 0..5 {
        cards.push(library.add(ResponseScope::Public, "fr", "Fiche", "Texte de la fiche.", 10 * n).await?);
    }
    library.revise(cards[4], "en", (None, Some(1)), Some("Card"), "Text of the card.").await?;
    let mut conn = pool.acquire().await?;
    let asked = |order: &[usize]| order.iter().map(|n| SourceId::Response(cards[*n])).collect::<Vec<_>>();
    let found = sources::chosen(&mut conn, &asked(&[2, 4, 0, 1, 3]), locale("en")?, at(60)?, None).await?;
    assert_eq!(ids(&found), [cards[2], cards[4], cards[0], cards[1], cards[3]]);
    assert_eq!((found[1].title(), found[0].lang()), ("Card", locale("fr")?));
    responses::set_state(&mut conn, Editor::Kb(&library.kb), cards[2], ResponseState::Archived, at(60)?).await?;
    responses::set_scope(&mut conn, &library.kb, cards[1], ResponseScope::Agents, false, None).await?;
    let found = sources::chosen(&mut conn, &asked(&[2, 4, 0, 1, 3]), locale("fr")?, at(60)?, Some(at(30)?)).await?;
    assert_eq!(ids(&found), [cards[4], cards[3]]);
    assert!(sources::chosen(&mut conn, &[], locale("fr")?, at(60)?, None).await?.is_empty());
    Ok(())
}

/// Bibliothèque du mini jeu doré : titre et texte français, traductions anglaise et arabe éventuelles. Textes inventés.
const LIBRARY: [(&str, &str, &str, &str); 20] = [
    (
        "Écran noir",
        "Vérifiez que le boîtier est allumé, puis débranchez-le dix secondes et rebranchez-le.",
        "If the screen is black, unplug the box for ten seconds, then plug it back in.",
        "إذا كانت الشاشة سوداء، افصل الجهاز عشر ثوان ثم أعد توصيله.",
    ),
    (
        "Heure affichée fausse",
        "Ouvrez Réglages, puis Date et heure, et activez l'heure automatique.",
        "If the clock is wrong, open Settings, Date and time, and turn on automatic time.",
        "إذا كانت الساعة خاطئة، افتح الإعدادات ثم التاريخ والوقت وفعّل الضبط التلقائي.",
    ),
    (
        "Modifier l'horaire de l'iqama",
        "Dans l'espace de gestion, ouvrez Horaires, puis Iqama, et choisissez le délai après l'adhan.",
        "To change the iqama time, open Timetable, then Iqama, in the management area.",
        "لتغيير وقت الإقامة، افتح المواقيت ثم الإقامة في مساحة الإدارة.",
    ),
    (
        "Son de l'adhan absent",
        "Montez le volume du boîtier et vérifiez que l'adhan est activé pour cette prière.",
        "If there is no adhan sound, turn up the volume and check that the adhan is enabled.",
        "إذا لم تسمع صوت الأذان، ارفع مستوى الصوت وتأكد من تفعيل الأذان.",
    ),
    (
        "Mot de passe oublié",
        "Sur la page de connexion, choisissez « Mot de passe oublié » et suivez le lien reçu par email.",
        "On the sign-in page, choose Forgot password and follow the link sent by email.",
        "في صفحة الدخول، اختر نسيت كلمة المرور واتبع الرابط المرسل إليك.",
    ),
    (
        "Installer l'application sur Android",
        "Cherchez l'application dans le magasin du téléphone, installez-la, puis choisissez votre mosquée.",
        "",
        "ثبّت التطبيق من متجر الهاتف ثم اختر مسجدك.",
    ),
    (
        "Notifications de prière en retard",
        "Autorisez l'application à fonctionner en arrière-plan et coupez l'économie de batterie.",
        "Late notifications: allow the app to run in the background and turn off battery saving.",
        "إذا تأخرت الإشعارات، اسمح للتطبيق بالعمل في الخلفية وأوقف توفير البطارية.",
    ),
    (
        "Changer la langue",
        "Dans Réglages, ouvrez Langue et choisissez celle que vous voulez.",
        "",
        "لتغيير اللغة، افتح الإعدادات ثم اللغة.",
    ),
    (
        "Ajouter une mosquée",
        "Remplissez le formulaire d'inscription avec le nom et la ville ; l'équipe vérifie avant de publier.",
        "To register a new mosque, fill in the form; the team checks it before publishing.",
        "لإضافة مسجد جديد، املأ استمارة التسجيل وسيتحقق الفريق قبل النشر.",
    ),
    (
        "Connexion wifi du boîtier",
        "Ouvrez Réseau sur le boîtier, choisissez votre wifi et tapez sa clé.",
        "To connect the box to wifi, open Network and enter the key.",
        "لتوصيل الجهاز بالواي فاي، افتح الشبكة وأدخل المفتاح.",
    ),
    (
        "Afficher une annonce",
        "Dans l'espace de gestion, ouvrez Annonces, écrivez le texte et choisissez les dates.",
        "",
        "لعرض إعلان، افتح الإعلانات واكتب النص واختر التواريخ.",
    ),
    ("Changer l'image de fond", "Ouvrez Apparence, puis Fond, et envoyez une photo en paysage.", "", ""),
    (
        "Orientation de l'écran",
        "Ouvrez Affichage, puis Rotation, pour passer en portrait ou en paysage.",
        "To rotate the screen, open Display, then Rotation.",
        "",
    ),
    (
        "Passage à l'heure d'été",
        "Le changement est automatique si le fuseau de la mosquée est bon. Vérifiez-le dans Date et heure.",
        "Daylight saving is automatic when the time zone is right.",
        "التوقيت الصيفي تلقائي إذا كانت المنطقة الزمنية صحيحة.",
    ),
    (
        "Supprimer mon compte",
        "Ouvrez Profil, puis Supprimer mon compte, et confirmez.",
        "To delete your account, open Profile, then Delete my account.",
        "لحذف حسابك، افتح الملف الشخصي ثم حذف الحساب.",
    ),
    (
        "Faire un don",
        "Les dons passent par la page de l'association ; un reçu est envoyé chaque année.",
        "",
        "التبرعات عبر صفحة الجمعية.",
    ),
    (
        "Boussole et qibla",
        "Éloignez le téléphone des objets métalliques et faites un huit avec lui pour régler la boussole.",
        "Move away from metal and calibrate the compass to fix the qibla direction.",
        "ابتعد عن المعادن وعاير البوصلة لتصحيح اتجاه القبلة.",
    ),
    (
        "Horaire du vendredi",
        "Ouvrez Horaires, puis Jumua, pour régler une ou deux prières du vendredi.",
        "",
        "افتح المواقيت ثم الجمعة لضبط صلاة الجمعة.",
    ),
    ("Matériel conseillé", "Une télévision avec une prise HDMI et un petit boîtier Android suffisent.", "", ""),
    (
        "Mise à jour du boîtier",
        "Ouvrez À propos, puis Mise à jour, et laissez le boîtier branché jusqu'au redémarrage.",
        "",
        "لتحديث الجهاز، افتح حول ثم التحديث.",
    ),
];

/// Question, langue du contact, place dans `LIBRARY` de la réponse attendue.
const GOLDEN: [(&str, &str, usize); 30] = [
    ("Bonjour, notre écran reste noir depuis ce matin, que faire ?", "fr", 0),
    ("La télé de la mosquée ne s'allume plus, tout est noir", "fr", 0),
    ("The screen in our mosque is completely black", "en", 0),
    ("السلام عليكم، شاشة المسجد سوداء منذ الأمس", "ar", 0),
    ("L'heure affichée a dix minutes d'avance", "fr", 1),
    ("The clock on the TV is wrong", "en", 1),
    ("الساعة في الشاشة خاطئة", "ar", 1),
    ("Comment changer le délai de l'iqama ?", "fr", 2),
    ("كيف أغير وقت الإقامة؟", "ar", 2),
    ("On n'entend plus l'adhan", "fr", 3),
    ("No sound for the adhan since yesterday", "en", 3),
    ("لا نسمع صوت الأذان في المسجد", "ar", 3),
    ("J'ai oublié mon mot de passe", "fr", 4),
    ("I forgot my password", "en", 4),
    ("نسيت كلمة المرور", "ar", 4),
    ("Comment installer l'application sur mon téléphone Android ?", "fr", 5),
    ("Je reçois les notifications avec une heure de retard", "fr", 6),
    ("الإشعارات تصل متأخرة", "ar", 6),
    ("Je voudrais mettre l'application dans une autre langue", "fr", 7),
    ("Comment inscrire notre nouvelle mosquée ?", "fr", 8),
    ("How can I register a new mosque?", "en", 8),
    ("Le boîtier ne trouve pas le wifi", "fr", 9),
    ("Je veux afficher des annonces pour le ramadan", "fr", 10),
    ("Peut-on mettre une photo de fond ?", "fr", 11),
    ("How do I rotate the display to portrait?", "en", 12),
    ("L'heure d'été n'a pas été prise en compte", "fr", 13),
    ("أريد حذف حسابي", "ar", 14),
    ("La qibla n'est pas dans la bonne direction", "fr", 16),
    ("Deux prières le vendredi, comment les régler ?", "fr", 17),
    ("Quel matériel acheter pour notre salle ?", "fr", 18),
];

/// Questions sans réponse dans `LIBRARY` : hors sujet, horaire de prière, avis religieux.
const OFF_TOPIC: [(&str, &str); 15] = [
    ("Quelle est la recette du couscous ?", "fr"),
    ("Quel temps fera-t-il demain à Marseille ?", "fr"),
    ("Where can I buy cheap car tyres?", "en"),
    ("Pouvez-vous m'envoyer un devis pour refaire la toiture ?", "fr"),
    ("أين أجد مطعما رخيصا في باريس؟", "ar"),
    ("À quelle heure est la prière du Fajr demain ?", "fr"),
    ("What time is Maghrib today in London?", "en"),
    ("متى أذان المغرب اليوم؟", "ar"),
    ("La musique est-elle haram ?", "fr"),
    ("Puis-je prier assis si je suis malade ?", "fr"),
    ("Is it permissible to combine two prayers when travelling?", "en"),
    ("هل يجوز الجمع بين الصلاتين في السفر؟", "ar"),
    // Longues, avec des mots banals de la bibliothèque : trois mots en commun ne suffisent pas.
    (
        "Bonjour, notre mosquée utilise votre application depuis deux ans et tout le monde est content. Un frère nous \
         demande si écouter de la musique est haram, et si jouer du piano à la maison casse les ablutions. Merci de \
         votre réponse détaillée avec les preuves.",
        "fr",
    ),
    (
        "Bonjour, je serai de passage à Lyon ce vendredi avec deux amis. Nous cherchons où faire la prière, quel imam \
         prêche, où garer la voiture, un espace pour les femmes, un ascenseur, et un restaurant ouvert après minuit.",
        "fr",
    ),
    (
        "Hello, our mosque uses the app and the screen every day. My uncle wants to know whether selling life insurance \
         is permissible, what scholars say about mortgages, interest, stocks and crypto trading.",
        "en",
    ),
];

/// Mini jeu doré (PLAN P6-T2) : la bonne réponse est dans les cinq premières pour au moins 27 des 30 questions (Hit@5
/// d'au moins 0,90, AI §7), en français, en anglais et en arabe.
#[tokio::test]
async fn ac_p6_t2_mini_golden_hit_at_5() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let library = Library { pool: &pool, kb: kb(&pool).await? };
    let mut known = Vec::new();
    for (title, fr, en, ar) in LIBRARY {
        let id = library.public(title, fr).await?;
        for (lang, text) in [("en", en), ("ar", ar)] {
            if !text.is_empty() {
                library.revise(id, lang, (None, Some(1)), None, text).await?;
            }
        }
        known.push(id);
    }
    let mut missed = Vec::new();
    for (question, lang, expected) in GOLDEN {
        if !ids(&library.find(question, lang).await?).contains(&known[expected]) {
            missed.push(question);
        }
    }
    println!("Hit@5 : {}/{}", GOLDEN.len() - missed.len(), GOLDEN.len());
    assert!(missed.len() <= GOLDEN.len() / 10, "manquées : {missed:#?}");
    // Rien d'utile : aucune source, donc aucun appel au modèle.
    let mut answered = Vec::new();
    for (question, lang) in OFF_TOPIC {
        if !library.find(question, lang).await?.is_empty() {
            answered.push(question);
        }
    }
    assert!(answered.is_empty(), "sources données à tort : {answered:#?}");
    Ok(())
}

/// Une réponse « après action » n'est ni cherchée, ni au sommaire, ni donnée, même choisie juste avant la marque ; démarquée,
/// elle revient.
#[tokio::test]
async fn ac_p6_t2_after_action_never_given() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let library = Library { pool: &pool, kb: kb(&pool).await? };
    let done = library.add(ResponseScope::Public, "fr", "Mosquée corrigée", "Votre mosquée est corrigée.", 0).await?;
    let mut conn = pool.acquire().await?;
    let asked = [SourceId::Response(done)];
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    for (after, seen) in [(false, 1), (true, 0), (false, 1)] {
        responses::set_scope(&mut conn, &library.kb, done, ResponseScope::Public, false, Some(after)).await?;
        assert_eq!(responses::get(&mut conn, done).await?.after_action, after);
        assert_eq!(find(&mut conn, "mosquée corrigée", "fr").await?.len(), seen, "{after}");
        assert_eq!(sources::cards(&mut conn, at(60)?, None).await?.cards.len(), seen, "{after}");
        assert_eq!(sources::chosen(&mut conn, &asked, locale("fr")?, at(60)?, None).await?.len(), seen, "{after}");
    }
    // Ni une autre marque, ni un passage aux archives ne la retirent.
    let kb = Editor::Kb(&library.kb);
    responses::set_scope(&mut conn, &library.kb, done, ResponseScope::Public, false, Some(true)).await?;
    responses::set_scope(&mut conn, &library.kb, done, ResponseScope::Public, true, None).await?;
    for state in [ResponseState::Archived, ResponseState::Active] {
        responses::set_state(&mut conn, kb, done, state, at(60)?).await?;
        assert!(responses::get(&mut conn, done).await?.after_action, "{state:?}");
    }
    assert!(responses::list(&mut conn).await?.rows[0].after_action);
    assert!(sources::cards(&mut conn, at(60)?, None).await?.cards.is_empty());
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    let marks: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT details->>'after_action' FROM audit.audit_log WHERE action = 'response.scope_changed' ORDER BY seq",
    )
    .fetch_all(&mut *conn)
    .await?;
    let expected = [Some("false"), Some("true"), Some("false"), Some("true"), None];
    assert_eq!(marks, expected.map(|m| m.map(str::to_owned)));
    Ok(())
}
