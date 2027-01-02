//! Page d'une conversation (P1-T8b), en lecture seule. Texte nouveau d'abord (P1-T6a), corps complet sous « Afficher
//! tout » ; le HTML d'un email s'ouvre à la demande dans une iframe isolée servie par `frame` (P1-T6c). Un numéro inconnu donne 404.

use std::collections::HashSet;

use askama::Template;
use axum::extract::{Path, State};
use axum::http::Uri;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::antivirus::Original;
use domain::attachment::{CopyExtent, Shown, SizeUnit, size_label};
use domain::authz::{
    can_assign, can_edit_contact, can_erase_person, can_follow_bot, can_merge_contacts, can_note, can_open_attachment,
    can_propose_tags, can_reception, can_reply,
};
use domain::bot::graph::walk::Origin;
use domain::bot::{Label, Texts};
use domain::catalogue::CatalogueField;
use domain::history::possible_duplicate;
use domain::inbox::{InboxView, neutralize_bidi, utc_day};
use domain::quote::{shown_text, without_image_marks};
use domain::richtext::{Block, Inline, authored_blocks, blocks};
use domain::tag::TagLabels;
use domain::{ConversationNumber, MessageId, Timestamp, limits};
use store::bot_trail::GivenAnswer;
use store::catalogue::CatalogueItem;
use store::conversation::RepoError;
use store::inbox::{self, AddressRequests, ConversationHead, MessageRow, OtherRequest};
use store::sessions::Activity;
use store::tags::{CatalogueTag, TagState};

use crate::contact_card::neutralized_lines;
use crate::inbox::{Filters, PaletteAction, Screen, load_screen};
use crate::response_list::language_name;
use crate::session::{Reread, Signed};
use crate::timeline::{Days, Line, RequestPath, Run};
use crate::triage::{UNSPECIFIED, pause_value, spoken_pause};
use crate::{AppState, Installed, assets, i18n, render, speaking, with_csrf};

struct Message {
    id: String,
    /// Bouton « renvoyer » : seulement pour un envoi au résultat inconnu, et pour qui peut répondre (P1-T9c2).
    resend: bool,
    /// Bouton « annuler l'envoi » : sous une réponse en file, pour qui peut répondre, et seulement pendant le délai
    /// réglé, 10 s par défaut (P1-T9c3, P1-T9c5) ; la valeur est le temps restant en millisecondes, que le script de la
    /// page utilise pour le retirer.
    cancel: Option<u64>,
    cancel_until_us: Option<i64>,
    /// Heure seule (UTC) : le jour est porté par le séparateur de jour ; `at` (infobulle) est complet.
    shown: String,
    /// Séparateur de jour à afficher avant ce message, s'il est le premier de son jour (UTC) : chaîne vide pour
    /// aujourd'hui (le gabarit écrit « Aujourd'hui »), sinon la date ISO.
    day: Option<String>,
    at: String,
    /// Date ISO 8601 (UTC) de l'attribut `datetime`.
    datetime: Option<String>,
    inbound: bool,
    /// Reçu par email ; sinon, écrit sur le site : formulaire, bot ou page de suivi.
    by_email: bool,
    /// Note interne (P1-T10) : lue par l'équipe seulement, sur fond safran, avec le mot « Note interne ».
    note: bool,
    /// Collègues nommés par la note (P1-T10b), noms neutralisés.
    mentioned: Vec<String>,
    author: String,
    /// Une ou deux lettres de l'auteur, dans son rond (P1-T22b) ; décoratif, le nom est écrit à côté.
    initials: String,
    /// Suit un message du même auteur, le même jour : nom masqué par le style, l'heure seule (P1-T19b).
    grouped: bool,
    /// Événements entre le message précédent et celui-ci (P2-T30).
    changes: Run,
    from_address: String,
    /// Texte affiché (le texte nouveau, sinon tout le texte), mis en forme par nous : paragraphes, listes, liens.
    blocks: Vec<Block>,
    /// Long message : raccourci à l'écran, avec « Afficher la suite ».
    long: bool,
    /// Les adresses écrites sont des liens ; jamais dans un message signalé par un avertissement.
    links: bool,
    /// Sous le bouton « ••• » : le reste du texte d'origine (signature, message cité), jamais mis en forme.
    rest: Option<String>,
    /// Une bulle à montrer : le texte, ou la phrase qui dit qu'il n'y en a pas.
    bubble: bool,
    /// Email mis en page, lu dans son HTML (P1-T23c) : l'original s'ouvre dans un cadre plus haut.
    letter: bool,
    /// Du texte est caché sous « ••• » : le bouton se voit davantage que s'il n'ouvre que la version HTML (P1-T23).
    cut: bool,
    /// Libellé du bouton « ••• », s'il a quelque chose à ouvrir (reste du texte ou version HTML).
    more: Option<&'static str>,
    has_html: bool,
    /// Clé du libellé d'une réponse de l'agent : en file, envoyée ou en échec.
    delivery: Option<&'static str>,
    /// Échec ou résultat inconnu : style de danger.
    delivery_failed: bool,
    /// Pourquoi la réponse n'est pas partie, et quoi faire (P1-T22r).
    why: Option<&'static str>,
    /// Réponse récente encore en file : la pastille se relit seule (P1-T20h), bornée par `DELIVERY_REFRESH_WINDOW_SECS`.
    refresh: bool,
    warnings: Vec<&'static str>,
    /// Traduction par l'IA d'un message reçu (P6-T3), sous l'original.
    translation: Option<crate::ai_text::Translation>,
    /// Pièces jointes (P1-T7c1), dans l'ordre d'arrivée ; toujours vide pour un observateur (D1).
    files: Vec<FileChip>,
}

/// Une pièce jointe sous son message : nom (neutralisé), taille, et ce qui l'accompagne.
struct FileChip {
    id: String,
    name: String,
    size: u64,
    unit: &'static str,
    opens: Opens,
    original: OriginalLink,
}

/// L'original d'une pièce reçue (P1-T7c2), si un antivirus est installé.
enum OriginalLink {
    /// Sain : lien de téléchargement.
    Open,
    /// Clé du texte qui dit pourquoi il est fermé.
    Not(&'static str),
    Nothing,
}

/// Ce que l'application peut servir : le contenu des pièces, et leur original.
#[derive(Clone, Copy)]
struct Plugged {
    blobs: bool,
    antivirus: Installed,
}

impl Plugged {
    fn of(state: &AppState) -> Self {
        Self { blobs: state.blobs.is_some(), antivirus: state.antivirus }
    }
}

/// Ce qui accompagne le nom et la taille d'une pastille.
enum Opens {
    /// Copie visible : lien et aperçu ; pour un PDF, l'écran dit que c'est la première page seulement.
    Copy(CopyExtent),
    /// Clé du texte qui dit pourquoi elle ne s'ouvre pas.
    Not(&'static str),
    /// Fichier que nous avons envoyé (P1-T7d3) : rien de plus, ni lien ni mention.
    Nothing,
}

impl FileChip {
    /// Sans stockage branché, aucune copie ne peut être servie : pas de lien mort, « pas encore ».
    fn of(file: store::attachments::ShownFile, plugged: Plugged) -> Self {
        let (size, unit) = size_label(file.size);
        let original = match file.original {
            _ if !plugged.blobs || plugged.antivirus == Installed::No => OriginalLink::Nothing,
            Original::Open => OriginalLink::Open,
            Original::Checking => OriginalLink::Not("attachment-checking"),
            Original::Unchecked => OriginalLink::Not("attachment-unchecked"),
            Original::Closed => OriginalLink::Nothing,
        };
        Self {
            id: file.id,
            name: neutralize_bidi(&file.name),
            size,
            unit: match unit {
                SizeUnit::Bytes => "size-bytes",
                SizeUnit::Kib => "size-kib",
                SizeUnit::Mib => "size-mib",
            },
            opens: match file.shown {
                Shown::Visible if plugged.blobs => Opens::Copy(file.extent),
                Shown::Visible | Shown::Waiting => Opens::Not("attachment-waiting"),
                Shown::Unreadable => Opens::Not("attachment-unreadable"),
                Shown::Blocked => Opens::Not("attachment-blocked"),
                Shown::Expired => Opens::Not("attachment-expired"),
                Shown::Sent => Opens::Nothing,
            },
            original,
        }
    }
}

/// Initiales d'un auteur : première lettre des deux premiers mots ; une seule hors de l'alphabet latin, où deux lettres
/// se lieraient (arabe). « ? » sans nom : le rond n'est jamais vide.
pub(crate) fn initials(name: &str) -> String {
    let letters = || name.split_whitespace().filter_map(|word| word.chars().find(|c| c.is_alphanumeric()));
    let latin = letters().take(2).all(|c| c < '\u{250}');
    let found: String = letters().take(if latin { 2 } else { 1 }).flat_map(char::to_uppercase).collect();
    if found.is_empty() { "?".to_owned() } else { found }
}

/// Comment nommer la personne d'une demande : son nom, sinon son adresse, sinon celle dont les emails reviennent.
fn person(head: &ConversationHead) -> String {
    let bouncing = head.bouncing.first().map(|(email, ..)| email.as_str());
    let names = [head.contact_name.as_deref(), head.contact_email.as_deref(), bouncing];
    let name = names.into_iter().flatten().map(neutralize_bidi).find(|name| !name.trim().is_empty());
    name.unwrap_or_default()
}

/// La raison d'un échec et la suite, d'après `outbox.send_error` (`SendFailure::error_code`, codes du travailleur). Seule une
/// non-remise (`smtp_permanent` sans code, ou plus rarement une adresse que nous ne savons pas écrire) accuse la seule adresse du contact ; un refus de notre serveur d'envoi, avec son
/// code, peut aussi viser l'adresse de la boîte (P2-T40a7) ; le reste vient de chez nous ou du réseau.
fn why_failed(code: Option<&str>) -> &'static str {
    match code.map(|code| code.split_once(':').map_or(code, |(kind, _)| kind)) {
        Some("smtp_permanent") if code != Some("smtp_permanent") => "reply-why-rejected",
        Some("smtp_permanent") => "reply-why-refused",
        Some("no_recipient") => "reply-why-no-address",
        Some("attachment_missing") => "reply-why-file",
        Some("smtp_transient" | "network" | "tls") => "reply-why-unreachable",
        _ => "reply-why-other",
    }
}

/// Le texte de blocs mis en forme, sans leurs adresses web.
fn plain(blocks: &[Block]) -> String {
    let lines = blocks.iter().flat_map(|(Block::Paragraph(l) | Block::Bullets(l) | Block::Numbered(l))| l);
    let part = |part: &Inline| match part {
        Inline::Text(text) | Inline::Bold(text) | Inline::Named { label: text, .. } => text.clone(),
        Inline::Link(_) => " ".to_owned(),
    };
    lines.map(|line| line.iter().map(part).collect::<String>() + "\n").collect()
}

/// Les mots d'un texte, sans les adresses web, la casse ni la ponctuation.
fn words(text: &str) -> impl Iterator<Item = String> {
    text.split_whitespace()
        .filter(|word| !word.contains("://"))
        .flat_map(|word| word.split(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}

/// Un email mis en page, lu dans son HTML (P1-T23c).
struct Letter {
    blocks: Vec<Block>,
    chars: usize,
    /// Sa version texte a des mots que ce HTML n'a pas.
    differs: bool,
}

/// `None` si le HTML n'a pas la moitié des mots de la version texte (images sans description, deux contenus différents) :
/// le texte reste alors la lecture, celle de la liste et de la recherche.
fn letter(html: &str, text: &str, links: bool) -> Option<Letter> {
    let blocks = mail::letter::blocks(html, links);
    let read = plain(&blocks);
    let known: HashSet<String> = words(&read).collect();
    let (all, missing) = words(text)
        .fold((0_usize, 0_usize), |(all, missing), word| (all + 1, missing + usize::from(!known.contains(&word))));
    (!blocks.is_empty() && missing * 2 <= all).then(|| Letter {
        blocks,
        chars: read.chars().count(),
        differs: missing > 0,
    })
}

/// Auteur d'un message, pour le regrouper : agent, note ou non, nom affiché, adresse.
type Author = (Option<String>, bool, String, String);

impl Message {
    /// Clé du canal d'un message reçu.
    fn channel(&self) -> &'static str {
        if self.by_email { "channel-email" } else { "channel-site" }
    }

    /// Réponse annulée : elle n'est jamais partie.
    fn unsent(&self) -> bool {
        self.delivery == Some("reply-cancelled")
    }

    /// Suite du même auteur le même jour, sans rien entre les deux (`joined`) : pas de nouvel en-tête. Une note ne se
    /// regroupe ni avec une réponse du même agent, ni l'inverse.
    fn group(&mut self, agent: Option<String>, joined: bool, previous: &mut Option<Author>) {
        let author = Some((agent, self.note, self.author.clone(), self.from_address.clone()));
        self.grouped = joined && self.day.is_none() && *previous == author && self.warnings.is_empty();
        *previous = author;
    }

    /// `person` : comment l'en-tête nomme la personne, pour un message reçu sans nom ni adresse (P1-T22q).
    fn of(row: MessageRow, person: &str, files: &[store::attachments::ShownFile], plugged: Plugged) -> Self {
        let suspicion = |reason: &str| row.suspicion.iter().any(|s| s == reason);
        let warnings = [
            (row.sender_mismatch, "warn-sender-mismatch"),
            (row.attached_unverified, "warn-unverified-attach"),
            (suspicion("dmarc_not_pass"), "warn-dmarc"),
            (suspicion("ambiguous_from"), "warn-ambiguous-from"),
            (suspicion("display_name_impersonation"), "warn-impersonation"),
            (row.from_junk, "warn-from-junk"),
        ];
        let files: Vec<_> = files.iter().filter(|f| f.message_id == row.id).cloned().collect();
        let inbound = row.kind == "inbound";
        let new_text = row.new_text.as_deref().map(|kept| shown_text(&row.body, kept));
        let shown = new_text.as_deref().unwrap_or(&row.body);
        // Une image montrée sous le message n'a plus besoin de sa marque « [image: … ] » dans le texte (P1-T23).
        let named = files.iter().filter(|_| inbound).map(|f| f.name.as_str());
        let read = &without_image_marks(shown, named);
        // Pas de bulle vide pour un texte fait de ces seules marques ; un email sans texte le dit toujours.
        let bubble = !read.trim().is_empty() || shown.trim().is_empty();
        let shown = read;
        // Gras et lien avec libellé : seulement dans un texte écrit par un agent (réponse P1-T19c, note P1-T10), jamais
        // dans un texte reçu.
        let note = row.kind == "internal_note";
        let warned = warnings.iter().any(|(on, _)| *on);
        let letter = row.letter.as_deref().and_then(|html| letter(html, shown, !warned));
        let is_letter = letter.is_some();
        let differs = letter.as_ref().is_some_and(|letter| letter.differs);
        let chars = letter.as_ref().map_or_else(|| shown.chars().count(), |letter| letter.chars);
        let blocks = match letter {
            Some(letter) => letter.blocks,
            None if row.kind == "public_reply" || note => authored_blocks(shown),
            None => blocks(shown),
        };
        let lines: usize =
            blocks.iter().map(|(Block::Paragraph(l) | Block::Bullets(l) | Block::Numbered(l))| l.len()).sum();
        // Le reste : ce qui suit le texte nouveau quand il ouvre le message, sinon tout le texte d'origine.
        let rest = new_text.as_deref().map(|new| match row.body.trim().strip_prefix(new.trim()) {
            Some(after) => (after.trim().to_owned(), "conversation-show-quoted"),
            None => (row.body.clone(), "conversation-show-all"),
        });
        // Lue dans son HTML : sa version texte, qui peut dire autre chose, reste sous « ••• ».
        let rest = rest.or_else(|| is_letter.then(|| (row.body.clone(), "conversation-show-all")));
        let rest = rest.filter(|(text, _)| !text.is_empty());
        let from_address = neutralize_bidi(row.from_address.as_deref().unwrap_or_default());
        let mut author = neutralize_bidi(row.author_name.as_deref().unwrap_or_default());
        if inbound && author.trim().is_empty() {
            author = if from_address.trim().is_empty() { person.to_owned() } else { from_address.clone() };
        }
        let warnings: Vec<_> = warnings.into_iter().filter(|(on, _)| *on).map(|(_, key)| key).collect();
        Self {
            grouped: false,
            long: lines > limits::MESSAGE_FOLD_LINES || chars > limits::MESSAGE_FOLD_CHARS,
            links: warnings.is_empty(),
            more: match &rest {
                Some(_) if row.has_html && !is_letter => Some("conversation-show-original"),
                Some(_) if row.has_html => Some("conversation-show-html"),
                Some((_, key)) => Some(key),
                None => row.has_html.then_some("conversation-show-html"),
            },
            bubble,
            cut: if is_letter { differs } else { rest.is_some() },
            letter: is_letter,
            rest: rest.map(|(text, _)| text),
            blocks,
            id: row.id,
            // Confirmé plus bas selon l'agent et la boîte.
            resend: row.resendable,
            cancel: None,
            cancel_until_us: row.cancel_until_us,
            datetime: crate::inbox::iso_minute(&row.at),
            shown: row.at.get(11..).unwrap_or_default().to_owned(),
            day: None,
            at: row.at,
            delivery_failed: matches!(row.delivery.as_str(), "failed" | "unknown"),
            why: (row.delivery == "failed").then(|| why_failed(row.send_error.as_deref())),
            refresh: false,
            changes: Run::default(),
            inbound,
            by_email: row.from_address.is_some(),
            note,
            mentioned: row.mentioned.iter().map(|name| neutralize_bidi(name)).collect(),
            initials: initials(&author),
            author,
            from_address,
            has_html: row.has_html,
            delivery: match row.delivery.as_str() {
                "queued" => Some("reply-queued"),
                "sent" => Some("reply-sent"),
                "failed" => Some("reply-failed"),
                "unknown" => Some("reply-unknown"),
                "cancelled" => Some("reply-cancelled"),
                "held" => Some("reply-held"),
                _ => None,
            },
            warnings,
            translation: None,
            files: files.into_iter().map(|f| FileChip::of(f, plugged)).collect(),
        }
    }
}

// À côté des autres pages : les tests de sécurité lisent `src/` à plat. Module enfant, pour lire `Message`.
#[path = "conversation_previous.rs"]
pub(crate) mod previous;

#[derive(Template)]
#[template(path = "conversation.html")]
struct ConversationPage<'a> {
    tr: i18n::Tr<'a>,
    /// Identifiant de la demande, que nomme le flux `/events` (P1-T8c) : la page se relit quand il paraît.
    conversation_id: String,
    csrf_token: String,
    screen: Screen,
    number: String,
    subject: String,
    contact: String,
    /// Adresses en échec (P2-T27) : (adresse, échec désigné au bouton, jour).
    bouncing: Vec<(String, i64, Option<String>)>,
    /// Ses autres adresses, celles où cette demande ne répond pas (P1-T16b).
    other_addresses: Vec<String>,
    email: String,
    status: &'static str,
    /// Assignation et priorité en lecture seule, pour qui ne peut pas les modifier.
    assignee_name: String,
    /// En absence (P1-T24).
    assignee_absent: bool,
    priority: &'static str,
    /// Langue de la demande en lecture seule : (code, nom dans sa langue) ; `None` : inconnue.
    language: Option<(String, String)>,
    /// Produit et thème de la demande (P3-T3c2, P2-T29b).
    choices: Vec<Choice>,
    /// Trajet de la demande, du bot à l'équipe (P1-T22g).
    path: Option<RequestPath>,
    messages: Vec<Message>,
    /// Événements après le dernier message affiché (P2-T30).
    trailing: Run,
    /// Messages plus anciens que ceux de la page ; le premier affiché sert de repère à leur lien.
    older: i64,
    /// La personne a des demandes d'avant celle-ci : le fil propose de les lire au-dessus (P1-T23b).
    earlier_requests: bool,
    /// La page montre une tranche ancienne : un lien ramène aux derniers messages.
    earlier: bool,
    /// Trop de pièces jointes pour une page : celles des messages les plus anciens ne sont pas listées (P1-T7c1).
    files_truncated: bool,
    /// Champ de note interne : seulement pour qui peut en écrire (P1-T10).
    can_note: bool,
    /// Exporter ou effacer les données de la personne (D3) : un lien vers chaque page.
    can_erase: bool,
    /// Ranger une autre fiche dans celle-ci (D2, P1-T16b).
    can_merge: bool,
    /// Corriger sa fiche (D2, P1-T16d).
    can_edit_contact: bool,
    /// Langue, mosquée liée et notes de sa fiche ; vides, rien n'est montré.
    contact_language: Option<String>,
    contact_mosque: String,
    contact_notes: String,
    /// Collègues qu'une note peut nommer (P1-T10b) : ceux qui traitent les demandes, noms neutralisés.
    note_members: Vec<String>,
    /// Formulaire de réponse : seulement pour qui peut répondre (P1-T9a), avec la version lue.
    reply_version: Option<i64>,
    /// Demande en spam ou fermée : pourquoi elle ne reçoit plus de réponse ; le champ de réponse est là, caché.
    reply_closed: Option<&'static str>,
    /// Intervalle de relecture de la pastille d'une réponse en file (P1-T20h), en secondes.
    refresh_secs: u64,
    /// Agent qui répond : le brouillon gardé dans l'onglet lui est propre (P1-T20).
    reply_owner: String,
    /// Brouillon de l'IA (P6-T5b2c) ; `None` tant qu'elle est éteinte : rien n'en paraît.
    ai: Option<crate::ai_draft::Panel>,
    /// Brouillon enregistré de cet agent (P1-T12f2), avec son instant et la version de la demande qu'il connaissait.
    draft: Option<store::drafts::Draft>,
    /// Fichiers joints à sa réponse (P1-T7d1), dans l'ordre d'ajout.
    reply_files: Vec<crate::reply_files::ReplyFileChip>,
    /// Le brouillon a plus de `REPLY_FILES_MAX` fichiers : la liste dit d'en retirer (P1-T7d2).
    reply_files_more: bool,
    /// Fin de la pause d'une demande reportée (P1-T20b) : (ISO 8601 UTC, texte UTC affiché sans script).
    snoozed_until: Option<(String, String)>,
    /// Demande ouverte après « Résoudre », « Reporter » ou « Spam » (P1-T20) : la suivante de la liste affichée, sinon la
    /// précédente ; aucune si la demande est seule.
    next: Option<String>,
    /// Bandeau d'après un geste (P1-T22f), à la place du champ.
    done: Option<crate::done::Done>,
    /// Action de statut offerte par le bandeau : cachée dans l'en-tête tant qu'il est là (une action, une place).
    undone: String,
    /// L'adresse du contact est vérifiée ou prouvée par ses emails (P1-T22i) ; sinon « adresse non confirmée » à côté de son nom (P1-T21c).
    email_verified: bool,
    /// Adresse tapée dans le formulaire et pas encore prouvée (P3-T1d3) : rappel avant un changement sensible.
    typed_address: bool,
    /// La personne de cette adresse a répondu « ce n'est pas moi » (P3-T3b).
    disowned: bool,
    /// Ligne d'état de l'en-tête (P1-T21c) : la demande m'est assignée ; sa priorité est haute ou urgente.
    mine: bool,
    urgent: bool,
    /// Délai d'annulation d'un envoi, en secondes (0 : pas d'annulation), dit sous le bouton d'envoi.
    cancel_secs: u64,
    /// Boîte en marche parallèle (P2-T10a) : dit avant l'envoi que rien ne partira, et après que la réponse est retenue.
    parallel: bool,
    /// Tri (statut, assignation, priorité) : seulement pour qui traite les conversations (P1-T11a).
    triage: Option<Triage>,
    /// La fiche contact vient d'être modifiée ou fusionnée : dit une fois (`waqf-htmx.js` l'ôte de l'adresse, P1-T22r).
    card_done: Option<&'static str>,
    /// Étiquettes de la demande, et celles qu'on peut encore ajouter (actives, pas déjà posées ; vide pour un lecteur).
    tags: Vec<TagChip>,
    addable: Vec<TagChip>,
    /// Étiquette proposée par l'IA (P6-T4), tant qu'on peut encore l'ajouter.
    suggested: Option<TagChip>,
    /// Lien discret « Proposer une étiquette » (P2-T26b).
    can_propose: bool,
    /// Autres demandes de la même personne (panneau de détails, P1-T15).
    recent: Vec<Recent>,
    /// Celles qui sont en cours (bandeau au-dessus du fil), et leur nombre exact.
    others_open: Vec<Recent>,
    others_open_total: i64,
    /// L'une d'elles est un doublon possible : le bandeau replié le dit sur sa ligne.
    others_duplicate: bool,
    /// Adresse non confirmée (contact provisoire) : le nombre de ses autres demandes, sans rien d'autre.
    others_hidden: Option<i64>,
    /// Raccourcis de la page, pour l'aide : (touche, clé de traduction).
    shortcuts: Vec<(&'static str, &'static str)>,
}

/// Produit ou thème de la demande : à choisir parmi les entrées en service, ou à lire seulement.
struct Choice {
    /// Fin de l'adresse et de l'identifiant du champ.
    id: &'static str,
    label: &'static str,
    /// Nom de l'entrée choisie, dans la langue de l'agent.
    name: Option<String>,
    /// (valeur, nom, choisie) : les entrées en service.
    items: Vec<(String, String, bool)>,
    /// L'entrée choisie n'est plus proposée : son nom se lit dans le champ.
    unlisted: bool,
    /// Le champ a quelque chose à offrir : une entrée en service, ou un choix à retirer.
    shown: bool,
}

impl Choice {
    /// `chosen` : code, puis nom en français, arabe et anglais. `offered` : les entrées en service, toutes sortes.
    fn of(
        field: CatalogueField,
        chosen: Option<&(String, String, String, String)>,
        offered: &[CatalogueItem],
        lang: &str,
    ) -> Self {
        let (id, label) = match field {
            CatalogueField::Product => ("product", "details-product"),
            CatalogueField::Theme => ("theme", "reports-topic"),
        };
        let code = chosen.map(|(code, ..)| code.as_str());
        let of_kind = offered.iter().filter(|item| item.kind == field.kind());
        let items: Vec<_> = of_kind
            .map(|item| {
                let name = neutralize_bidi(label_in(&item.labels, lang));
                (item.id.as_uuid().to_string(), name, code == Some(item.code.as_str()))
            })
            .collect();
        let unlisted = code.is_some() && !items.iter().any(|(.., chosen)| *chosen);
        let name = chosen.map(|(_, fr, ar, en)| name_in((fr, ar, en), lang));
        let shown = unlisted || !items.is_empty();
        Self { id, label, name, items, unlisted, shown }
    }
}

/// Étiquette affichée : libellé dans la langue de l'agent et couleur du catalogue.
struct TagChip {
    id: String,
    label: String,
    color: String,
    /// Texte d'aide de l'étiquette ; vide : aucun.
    description: String,
}

/// Libellé de l'étiquette dans la langue de l'agent (français par défaut).
pub(crate) fn tag_label(tag: &CatalogueTag, lang: &str) -> String {
    label_in(&tag.labels, lang).to_owned()
}

/// Une réponse donnée au bot, comme du texte.
pub(crate) struct Given {
    /// Langue et intitulé de la question ; `None` : question effacée ou inconnue.
    pub(crate) title: Option<(String, String)>,
    pub(crate) value: String,
}

pub(crate) fn given(tr: &i18n::Tr<'_>, answer: &GivenAnswer) -> Given {
    let own = answer.titles.iter().find(|(locale, _)| locale.as_str() == tr.lang());
    let title = own.or(answer.titles.first());
    Given {
        title: title.map(|(locale, title)| (locale.as_str().to_owned(), neutralize_bidi(title))),
        value: answer.value.split('\n').map(neutralize_bidi).collect::<Vec<_>>().join("\n"),
    }
}

/// Les boutons choisis, dans la langue de l'agent si la version la sert, puis le bouton fixe s'il y en a un : (langue, texte).
pub(crate) fn bot_way(tr: &i18n::Tr<'_>, labels: &[Texts<Label>], origin: Origin) -> Vec<(String, String)> {
    let shown = |label: &Texts<Label>| {
        let own = label.entries().iter().find(|(locale, _)| locale.as_str() == tr.lang());
        let (locale, text) = own.or(label.entries().first())?;
        Some((locale.as_str().to_owned(), neutralize_bidi(text.as_str())))
    };
    // Un parcours qui mène droit à l'équipe.
    let start = || labels.is_empty().then(|| (tr.lang().to_owned(), tr.msg("details-bot-start").to_string()));
    labels.iter().filter_map(shown).chain(bot_end(tr, origin).or_else(start)).collect()
}

/// Le bouton fixe par lequel le visiteur est venu écrire, et sa langue ; `None` : un bouton du bot l'y a mené.
pub(crate) fn bot_end(tr: &i18n::Tr<'_>, origin: Origin) -> Option<(String, String)> {
    let key = match origin {
        Origin::DontKnow(_) => "bot-unknown",
        Origin::Solved(_) => "bot-solved",
        Origin::WriteTeam(_) => "home-write",
        Origin::Block(_) | Origin::Gap(_) => return None,
    };
    Some((tr.lang().to_owned(), tr.msg(key).to_string()))
}

/// Celui des trois noms (français, arabe, anglais) qui est dans la langue de la page.
pub(crate) fn name_in((fr, ar, en): (&str, &str, &str), lang: &str) -> String {
    neutralize_bidi(match lang {
        "ar" => ar,
        "en" => en,
        _ => fr,
    })
}

/// Libellé dans la langue de la page (français par défaut).
pub(crate) fn label_in<'a>(labels: &'a TagLabels, lang: &str) -> &'a str {
    match lang {
        "ar" => labels.ar(),
        "en" => labels.en(),
        _ => labels.fr(),
    }
}

fn tag_chip(tag: &CatalogueTag, lang: &str) -> TagChip {
    TagChip {
        id: tag.id.as_uuid().to_string(),
        label: tag_label(tag, lang),
        color: tag.color.as_str().to_owned(),
        description: tag.description.as_str().to_owned(),
    }
}

/// Autre demande du contact.
#[derive(Clone)]
struct Recent {
    number: String,
    subject: String,
    status: &'static str,
    /// Nom de l'agent assigné (vide : non assignée).
    assignee: String,
    /// En cours : ouverte, en attente ou en pause.
    open: bool,
    /// Demande d'un contact provisoire de la même adresse : signalée, jamais dans le bandeau.
    unconfirmed: bool,
    /// Reçue à moins de 24 h de la demande lue, ou même objet (`domain::history::possible_duplicate`).
    duplicate: bool,
    /// Ouverte après la fermeture de la demande lue (`OtherRequest::follows`) : jamais dite « doublon ».
    follows: bool,
}

struct Triage {
    version: i64,
    /// Actions de statut de l'en-tête : (valeur du formulaire, libellé), au plus deux ; le gabarit choisit leur forme.
    head: Vec<(&'static str, &'static str)>,
    /// Les autres actions de statut possibles (spam), sous « Autres actions ».
    more: Vec<(&'static str, &'static str)>,
    priority: String,
    priorities: [(&'static str, &'static str); 4],
    /// Langue de la demande (code), et celles qu'on peut choisir : (code, nom dans sa langue).
    language: Option<String>,
    languages: [(&'static str, &'static str); 9],
    /// Langue écrite avant la liste, hors d'elle : affichée par son code, sans être proposée.
    unlisted: Option<String>,
    assignee: Option<String>,
    /// L'agent connecté : « Me l'assigner » (même route, sa propre identité).
    me: String,
    /// « Passer à » (P1-T22b) : qui peut recevoir la demande, sans la personne qui l'a déjà ; pour une demande libre, sans
    /// soi (« Me l'assigner » est à côté).
    /// (identifiant, nom, en absence).
    colleagues: Vec<(String, String, bool)>,
    /// Durées de « Mettre en pause » (P1-T20b) : (valeur du formulaire, libellé), puis le libellé de l'habituelle.
    pauses: Vec<(String, String)>,
    usual_pause: String,
}

/// Actions de statut offertes depuis un statut (la table d'états en refuse d'autres : le serveur décide). « Pas un spam »
/// ne s'offre qu'à l'admin.
fn status_actions(status: &str, admin: bool) -> Vec<(&'static str, &'static str)> {
    let all = [
        ("reopen", "action-reopen", ["resolved", "", ""]),
        ("snooze", "action-snooze", ["open", "pending", ""]),
        ("unsnooze", "action-unsnooze", ["snoozed", "", ""]),
        ("spam", "action-spam", ["open", "pending", "snoozed"]),
        ("not-spam", "action-not-spam", ["spam", "", ""]),
        // En dernier : le geste qui finit la demande est au bout de la ligne (F-INBOX-9).
        ("resolve", "action-resolve", ["open", "pending", "snoozed"]),
    ];
    all.into_iter()
        .filter(|(value, _, from)| from.contains(&status) && (admin || *value != "not-spam"))
        .map(|(value, key, _)| (value, key))
        .collect()
}

/// Langues qu'un agent peut donner à une demande (P1-T13c3) : celles que la réception sait reconnaître
/// (`domain::language`), chacune nommée dans sa propre langue, les plus fréquentes d'abord.
pub(crate) const LANGUAGES: [(&str, &str); 9] = [
    ("fr", "Français"),
    ("ar", "العربية"),
    ("en", "English"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("pt", "Português"),
    ("tr", "Türkçe"),
];

/// (code, nom) d'une langue de la liste, seulement pour son code exact.
pub(crate) fn known_language(code: &str) -> Option<(&'static str, &'static str)> {
    LANGUAGES.into_iter().find(|(known, _)| *known == code)
}

pub(crate) fn priority_key(priority: &str) -> Option<&'static str> {
    Some(match priority {
        "low" => "priority-low",
        "normal" => "priority-normal",
        "high" => "priority-high",
        "urgent" => "priority-urgent",
        _ => return None,
    })
}

/// Vue de la liste affichée à côté de la conversation : `?view=`, sinon « Toutes ouvertes » (valeur absente ou inconnue).
fn list_view(uri: &Uri) -> InboxView {
    let asked = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        .find(|(key, _)| key == "view")
        .and_then(|(_, value)| InboxView::parse(&value));
    asked.unwrap_or(InboxView::Open)
}

/// `?before=` : repère d'une tranche de messages plus anciens. Présent mais illisible : erreur.
fn before(uri: &Uri) -> Result<Option<MessageId>, ()> {
    url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        .find(|(key, _)| key == "before")
        .map(|(_, value)| MessageId::parse(&value).map_err(|_| ()))
        .transpose()
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Reread(Signed { principal, .. }, activity): Reread,
    headers: HeaderMap,
    Path(number): Path<String>,
    uri: Uri,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(before) = before(&uri) else { return StatusCode::NOT_FOUND.into_response() };
    let screen = state.i18n.negotiate(&headers);
    let screen_lang = screen.lang();
    let found =
        async {
            let mut conn = state.pool.acquire().await?;
            let page = inbox::conversation(&mut conn, number, before.as_ref()).await?;
            // Ouvrir la demande marque lues les mentions qui me nomment dans les notes affichées (P1-T10c), avant de compter
            // celles qui restent. Un échec n'empêche pas de lire la demande : la mention reste non lue. Une relecture de fond
            // (temps réel, pastille d'envoi) ne prouve pas que l'agent l'a vue : elle ne marque rien.
            if activity == Activity::Agent
                && let Some((id, page)) =
                    page.as_ref().and_then(|page| Some((domain::ConversationId::parse(&page.head.id).ok()?, page)))
            {
                let shown: Vec<String> = page.messages.iter().map(|m| m.id.clone()).collect();
                let now = state.clock.now();
                if let Err(error) = store::note::mark_seen(&mut conn, principal.agent(), id, &shown, now).await {
                    tracing::error!(%error, "conversation : mentions non marquées lues");
                }
            }
            let agents =
                if can_assign(&principal).is_ok() { store::agents::assignable(&mut conn).await? } else { Vec::new() };
            let recent = match page.as_ref() {
                Some(page) => Some(inbox::address_requests(&mut conn, &page.head.id).await?),
                None => None,
            };
            // Catalogue et étiquettes posées : lus seulement pour une demande trouvée.
            let (catalogue, posed) = match page.as_ref() {
                Some(page) => {
                    let catalogue = store::tags::list(&mut conn).await.map_err(|error| {
                        tracing::error!(%error, "conversation : catalogue des étiquettes illisible");
                        RepoError::Corrupt
                    })?;
                    let suggested = crate::ai_tag::proposed(&state, &mut conn, &principal, &page.head.id).await;
                    (catalogue, (inbox::conversation_tags(&mut conn, &page.head.id).await?, suggested))
                }
                None => (Vec::new(), (Vec::new(), None)),
            };
            // Produits et thèmes en service : seulement pour qui peut les choisir.
            let offered = if can_assign(&principal).is_ok() {
                let items = store::catalogue::list(&mut conn).await.map_err(|error| {
                    tracing::error!(%error, "conversation : catalogue des produits illisible");
                    RepoError::Corrupt
                })?;
                items.into_iter().filter(|item| !item.retired).collect()
            } else {
                Vec::new()
            };
            // Brouillon de l'agent qui répond (P1-T12f2) : rendu dans le champ s'il n'a rien de plus récent dans l'onglet.
            // Un brouillon illisible n'empêche pas d'ouvrir la demande : le champ reste vide.
            let draft = match (page.as_ref(), can_reply(&principal)) {
                (Some(page), Ok(cap)) => match domain::ConversationId::parse(&page.head.id) {
                    Ok(id) => store::drafts::read(&mut conn, &cap, id).await.unwrap_or_else(|error| {
                        tracing::error!(%error, "conversation : brouillon illisible");
                        None
                    }),
                    Err(_) => None,
                },
                _ => None,
            };
            let ai = match (page.as_ref(), can_reply(&principal)) {
                (Some(page), Ok(cap)) => match domain::ConversationId::parse(&page.head.id) {
                    Ok(id) => {
                        let mut panel = crate::ai_draft::panel(&state, &mut conn, &principal, &cap, id).await;
                        if let Some(panel) = &mut panel {
                            let langs = (page.head.language.as_deref(), &screen);
                            panel.reply = crate::ai_text::reply_panel(&state, &mut conn, &cap, id, langs).await;
                            if panel.summary {
                                panel.recap = crate::ai_text::recap_panel(&mut conn, &cap, id, screen_lang).await;
                            }
                        }
                        (panel, crate::ai_text::of_messages(&state, &mut conn, &cap, id, screen_lang).await)
                    }
                    Err(_) => (None, None),
                },
                _ => (None, None),
            };
            // Fichiers joints à sa réponse (P1-T7d1) : privés à l'agent qui écrit.
            let attached = match (page.as_ref(), can_reply(&principal)) {
                (Some(page), Ok(cap)) => match domain::ConversationId::parse(&page.head.id) {
                    Ok(id) => store::reply_files::list(&mut conn, &cap, id).await?,
                    Err(_) => Vec::new(),
                },
                _ => Vec::new(),
            };
            // Pièces jointes des messages affichés (P1-T7c1) : jamais lues pour un observateur (D1).
            let files = match (page.as_ref(), can_open_attachment(&principal)) {
                (Some(page), Ok(cap)) => {
                    let shown: Vec<String> = page.messages.iter().map(|m| m.id.clone()).collect();
                    store::attachments::for_messages(&mut conn, &cap, &shown, state.clock.now()).await?
                }
                _ => store::attachments::PageFiles { files: Vec::new(), truncated: false },
            };
            // Une version illisible n'empêche pas d'ouvrir la demande. Un email ne vient pas du bot : rien à lire.
            let asked = page.as_ref().map(|page| &page.head).filter(|head| head.from_form || head.bot.is_some());
            let (bot, told) = match asked {
                Some(head) => {
                    let bot = head.bot.as_ref().map(|(version, from, path)| (*version, from.as_str(), path.as_slice()));
                    store::bot_trail::of_request(&mut conn, &head.id, bot).await?
                }
                None => (None, Vec::new()),
            };
            Ok::<_, RepoError>(page.map(|page| {
                (page, agents, recent, (catalogue, posed, offered), (draft, ai), files, attached, bot, told)
            }))
        };
    let (page, agents, recent, (catalogue, posed, offered), (draft, ai), files, attached, bot, told) = match found.await
    {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "conversation illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let (reply_files, reply_files_more) = crate::reply_files::chips(attached);
    let (ai, translations) = ai;
    let (posed, suggested) = posed;
    let head = page.head;
    let (number, older) = (number.to_text(prefix), page.older);
    let subject = neutralize_bidi(&head.subject);
    let email = neutralize_bidi(head.contact_email.as_deref().unwrap_or_default());
    let bouncing: Vec<(String, i64, Option<String>)> =
        head.bouncing.iter().map(|(email, since, day)| (neutralize_bidi(email), *since, day.clone())).collect();
    let contact = person(&head);
    let Some(status) = crate::inbox::status_key(&head.status) else {
        tracing::error!("conversation : statut incohérent en base");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let email_verified = head.contact_email_confirmed;
    // Collègues qu'une note peut nommer (P1-T10b) : la liste des assignables, déjà lue pour qui traite les demandes.
    let note_members: Vec<String> = if can_note(&principal).is_ok() {
        // Jamais soi-même : une note ne nomme pas son auteur.
        let author = principal.agent().to_string();
        agents.iter().filter(|a| a.id != author).map(|a| neutralize_bidi(&a.display_name)).collect()
    } else {
        Vec::new()
    };
    let triage = can_assign(&principal).ok().and_then(|_| {
        priority_key(&head.priority)?;
        let priorities = ["low", "normal", "high", "urgent"].map(|p| (p, priority_key(p).unwrap_or("priority-normal")));
        let admin = can_reception(&principal).is_ok();
        let (more, top) = status_actions(&head.status, admin).into_iter().partition(|(value, _)| *value == "spam");
        let own_id = principal.agent().to_string();
        let (pauses, tr) = (state.service.get().pauses, state.i18n.negotiate(&headers));
        Some(Triage {
            version: head.version,
            more,
            head: top,
            me: own_id.clone(),
            priority: head.priority.clone(),
            priorities,
            language: head.language.clone(),
            languages: LANGUAGES,
            unlisted: head.language.clone().filter(|code| known_language(code).is_none()),
            assignee: head.assignee_id.clone(),
            colleagues: agents
                .into_iter()
                .filter(|a| a.id != *head.assignee_id.as_ref().unwrap_or(&own_id))
                .map(|a| (a.id, neutralize_bidi(&a.display_name), !a.available))
                .collect(),
            pauses: pauses.choices().into_iter().map(|p| (pause_value(p), spoken_pause(&tr, p))).collect(),
            usual_pause: spoken_pause(&tr, pauses.usual()),
        })
    });
    let can_triage = triage.is_some();
    let resolvable = triage.as_ref().is_some_and(|t| t.head.iter().any(|(value, _)| *value == "resolve"));
    let me = can_reply(&principal).ok().map(|cap| cap.agent().to_string());
    let reply_version = me.as_ref().map(|_| head.version);
    // L'envoi serait refusé (`reply-closed`) : le champ est mis de côté avec son texte, et la page dit pourquoi.
    let reply_closed = match head.status.as_str() {
        "spam" => Some("reply-closed-spam"),
        "closed" => Some("reply-closed-final"),
        _ => None,
    };
    let can = reply_version.is_some() && reply_closed.is_none();
    let notes = can_note(&principal).is_ok();
    // Une action de statut est offerte (en-tête ou « Autres actions ») : la commande de la palette en dépend.
    let offers = |value: &str| {
        triage
            .as_ref()
            .is_some_and(|t| t.head.iter().any(|(v, _)| *v == value) || t.more.iter().any(|(v, _)| *v == value))
    };
    let snoozable = offers("snooze") || offers("unsnooze");
    // Le sélecteur d'ajout n'existe que s'il reste une étiquette active à poser : la commande en dépend.
    let can_tag = can_triage && catalogue.iter().any(|t| t.state == TagState::Active && !posed.contains(&t.id));
    let can_choose = |field: CatalogueField| {
        let chosen = match field {
            CatalogueField::Product => &head.product,
            CatalogueField::Theme => &head.theme,
        };
        can_triage && (chosen.is_some() || offered.iter().any(|item| item.kind == field.kind()))
    };
    let manages = can_erase_person(&principal).is_ok() || (head.mergeable && can_merge_contacts(&principal).is_ok());
    let shortcuts = [
        (can, "r", "shortcut-reply"),
        (can || notes, "Ctrl Enter", "shortcut-send"),
        (notes, "n", "shortcut-note"),
        (triage.is_some(), "a", "shortcut-assign"),
        (resolvable, "e", "shortcut-resolve"),
        (snoozable, "z", "shortcut-snooze"),
        (triage.is_some(), "p", "shortcut-priority"),
        (can_tag, "t", "shortcut-tag"),
        (true, "[", "shortcut-volet"),
        (true, "/", "go-search"),
        (true, "Ctrl K", "shortcut-palette"),
        (true, "Ctrl J", "parole-label"),
        (true, "?", "shortcut-help"),
    ];
    let shortcuts = shortcuts.into_iter().filter(|(on, ..)| *on).map(|(_, key, label)| (key, label)).collect();
    let assignable = triage.as_ref().is_some_and(|t| t.assignee.is_none());
    let actions = [
        (can, "reply", "palette-reply", "focus", "#reply-body", Some("r")),
        (can && ai.is_some(), "ai", "ai-draft-palette", "click", "#ia-demander", None),
        (notes, "note", "palette-note", "focus", "#note-body", Some("n")),
        (triage.is_some(), "assign", "palette-assign", "focus", "#triage-assignee", Some("a")),
        (assignable, "assign-me", "triage-assign-me", "click", "#assign-me", None),
        (offers("snooze"), "snooze", "palette-snooze", "click", "#status-snooze", Some("z")),
        (offers("unsnooze"), "unsnooze", "action-unsnooze", "click", "#status-unsnooze", Some("z")),
        (offers("resolve"), "resolve", "action-resolve", "click", "#status-resolve", Some("e")),
        (offers("reopen"), "reopen", "action-reopen", "click", "#status-reopen", None),
        (triage.is_some(), "priority", "triage-priority", "focus", "#triage-priority", Some("p")),
        (triage.is_some(), "language", "details-language", "focus", "#triage-language", None),
        (can_choose(CatalogueField::Product), "product", "details-product", "focus", "#triage-product", None),
        (can_choose(CatalogueField::Theme), "theme", "reports-topic", "focus", "#triage-theme", None),
        (can_tag, "tag", "palette-tag", "focus", "#triage-tag", Some("t")),
        (offers("spam"), "spam", "action-spam", "click", "#status-spam", None),
        (manages, "person", "person-manage", "focus", "#gerer-personne", None),
        (true, "shortcuts", "shortcuts-open", "click", "#shortcuts-open", Some("?")),
        (true, "parole", "parole-label", "focus", "#parole-texte", Some("Ctrl J")),
    ];
    let actions: Vec<_> = actions
        .into_iter()
        .filter(|(on, ..)| *on)
        .map(|(_, id, label, run, target, key)| PaletteAction { id, label, run, target, key })
        .collect();
    let now = state.clock.now();
    let today = utc_day(now.as_unix_micros());
    let mut days = Days { previous: None, today };
    let mut changes = page.events.into_iter().filter_map(|e| Line::of(e, &catalogue)).peekable();
    let mut previous_author = None;
    let plugged = Plugged::of(&state);
    let usual = head.language.clone();
    let messages: Vec<Message> = page
        .messages
        .into_iter()
        .map(|row| {
            let row_at_us = row.at_us;
            let between = std::iter::from_fn(|| changes.next_if(|line| line.at_us < row_at_us)).collect();
            let between = Run::new(between, &mut days);
            // Seul l'auteur d'une réponse peut l'annuler (F-MAIL-OUT-4) : le bouton n'est offert qu'à lui.
            let own = me.is_some() && row.author_agent_id == me;
            let agent = row.author_agent_id.clone();
            let mut message = Message::of(row, &contact, &files.files, plugged);
            message.day = days.mark(row_at_us, &message.at);
            message.group(agent, between.lines.is_empty(), &mut previous_author);
            message.changes = between;
            if let Some(known) = translations.as_ref().filter(|_| message.inbound) {
                message.translation = crate::ai_text::Translation::of(
                    known.get(&message.id),
                    &plain(&message.blocks),
                    usual.as_deref(),
                    screen_lang,
                );
            }
            // Marche parallèle (P2-T10a) : le renvoi serait refusé, il n'est pas offert.
            message.resend &= me.is_some() && !head.parallel;
            let window_us =
                i64::try_from(limits::DELIVERY_REFRESH_WINDOW_SECS.saturating_mul(1_000_000)).unwrap_or(i64::MAX);
            // Une date dans le futur (horloges décalées) ne prolonge pas la relecture : âge borné des deux côtés.
            let age_us = now.as_unix_micros().saturating_sub(row_at_us);
            message.refresh = message.delivery == Some("reply-queued") && (-window_us..window_us).contains(&age_us);
            let left_us = message.cancel_until_us.map(|until| until.saturating_sub(now.as_unix_micros()));
            message.cancel = left_us.filter(|left| own && *left > 0).and_then(|left| u64::try_from(left / 1_000).ok());
            message
        })
        .collect();
    let trailing = Run::new(changes.collect(), &mut days);
    let earlier = before.is_some();
    let filters = Filters::readable(uri.query().unwrap_or_default());
    let mut screen = match load_screen(&state, &principal, list_view(&uri), None, &filters, Some(&number)).await {
        Ok(screen) => screen,
        Err(code) => return code.into_response(),
    };
    screen.nav.actions = actions;
    // La suivante de la liste, sinon celle d'avant ; hors de la page chargée (longue file, demande ouverte par la
    // recherche) ou dernière ligne d'une page qui a une suite : la tête de la liste, la plus pressée.
    let next = match screen.rows.iter().position(|row| row.current) {
        Some(at) => screen
            .rows
            .get(at + 1)
            .or_else(|| at.checked_sub(1).filter(|_| screen.next.is_none()).and_then(|before| screen.rows.get(before))),
        None => None,
    };
    let next = next.or_else(|| screen.rows.iter().find(|row| !row.current)).map(|row| row.number.clone());
    let done = triage.as_ref().and_then(|t| {
        let name = neutralize_bidi(head.assignee_name.as_deref().unwrap_or_default());
        let assignee = head.assignee_id.as_deref().map(|id| (id, name.as_str()));
        let query = uri.query().unwrap_or_default();
        crate::done::read(query, prefix, &number, &head.status, assignee, &t.me, &t.head)
    });
    let card = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()).find(|(key, _)| key == "fiche");
    let card_done = match card.as_ref().map(|(_, done)| done.as_ref()) {
        Some("edited") => Some("card-saved"),
        Some("merged") => Some("merge-done"),
        _ => None,
    };
    let earlier_requests = matches!(recent, Some(AddressRequests::Listed { earlier: true, .. }));
    let (recent, others_open_total, others_hidden) = match recent {
        Some(AddressRequests::Listed { created_us, in_progress, requests, .. }) => {
            let this = (Timestamp::from_unix_micros(created_us).ok(), head.subject.as_str());
            (requests.into_iter().filter_map(|r| recent_request(r, this, prefix)).collect(), in_progress, None)
        }
        Some(AddressRequests::Hidden { total }) => (Vec::new(), 0, Some(total)),
        None => (Vec::new(), 0, None),
    };
    let others_open: Vec<Recent> = recent.iter().filter(|r: &&Recent| r.open && !r.unconfirmed).cloned().collect();
    let others_duplicate = others_open.iter().any(|r| r.duplicate);
    let speaks = screen.nav.speaks;
    let page = with_csrf(&state, &headers, |tr, csrf_token| {
        let fields = [(CatalogueField::Product, &head.product), (CatalogueField::Theme, &head.theme)];
        let choices = fields.map(|(field, chosen)| Choice::of(field, chosen.as_ref(), &offered, tr.lang())).into();
        let path = RequestPath::of(&tr, &head, bot.as_ref(), &told, can_follow_bot(&principal).is_ok());
        let mut screen = screen;
        screen.localise(&tr);
        let lang = tr.lang().to_owned();
        let contact_language = head.contact_language.as_deref().map(|code| language_name(&tr, code));
        let tags = catalogue.iter().filter(|t| posed.contains(&t.id)).map(|t| tag_chip(t, &lang)).collect();
        let free = || catalogue.iter().filter(|t| t.state == TagState::Active && !posed.contains(&t.id));
        let suggested = free().find(|t| Some(t.id) == suggested).map(|t| tag_chip(t, &lang));
        let addable = free().map(|t| tag_chip(t, &lang)).collect();
        let view = ConversationPage {
            card_done,
            tr,
            conversation_id: head.id.clone(),
            tags,
            addable: if can_triage { addable } else { Vec::new() },
            suggested,
            can_propose: can_propose_tags(&principal).is_ok(),
            csrf_token,
            screen,
            assignee_name: neutralize_bidi(head.assignee_name.as_deref().unwrap_or_default()),
            assignee_absent: head.assignee_absent,
            priority: priority_key(&head.priority).unwrap_or("priority-normal"),
            // Une langue hors de la liste (écrite avant elle) s'affiche par son code.
            language: head.language.as_deref().map(|code| {
                let name = known_language(code).map_or(code, |(_, name)| name);
                (code.to_owned(), name.to_owned())
            }),
            choices,
            path,
            recent,
            others_open,
            others_open_total,
            others_duplicate,
            others_hidden,
            number,
            subject,
            contact,
            email,
            bouncing,
            other_addresses: head
                .addresses
                .iter()
                .filter(|address| head.contact_email.as_ref() != Some(address))
                .map(|address| neutralize_bidi(address))
                .collect(),
            status,
            messages,
            trailing,
            older,
            earlier_requests,
            earlier,
            files_truncated: files.truncated,
            reply_version,
            reply_closed,
            can_note: notes,
            can_erase: can_erase_person(&principal).is_ok(),
            can_merge: head.mergeable && can_merge_contacts(&principal).is_ok(),
            can_edit_contact: head.editable && can_edit_contact(&principal).is_ok(),
            contact_language,
            contact_mosque: neutralize_bidi(head.contact_mosque.as_deref().unwrap_or_default()),
            contact_notes: head.contact_notes.as_deref().map(neutralized_lines).unwrap_or_default(),
            note_members,
            refresh_secs: limits::DELIVERY_REFRESH_INTERVAL_SECS,
            reply_owner: me.clone().unwrap_or_default(),
            ai: ai.filter(|_| reply_closed.is_none()),
            draft,
            reply_files,
            reply_files_more,
            snoozed_until: head
                .snoozed_until
                .as_deref()
                .filter(|_| head.status == "snoozed")
                .and_then(|at| Some((crate::inbox::iso_minute(at)?, at.to_owned()))),
            next,
            undone: done.as_ref().and_then(|d| d.undo.as_ref()).map(|(_, value, _)| value.clone()).unwrap_or_default(),
            done,
            email_verified,
            typed_address: head.from_form && !email_verified,
            disowned: head.disowned,
            mine: head.assignee_id.as_deref() == Some(principal.agent().to_string().as_str()),
            urgent: matches!(head.priority.as_str(), "high" | "urgent"),
            cancel_secs: state.service.get().cancel.secs(),
            parallel: head.parallel,
            triage,
            shortcuts,
        };
        render(&view)
    });
    speaking(speaks, page)
}

fn recent_request(
    row: OtherRequest,
    this: (Option<Timestamp>, &str),
    prefix: &domain::ConversationPrefix,
) -> Option<Recent> {
    let number = ConversationNumber::new(u64::try_from(row.number).ok()?).ok()?.to_text(prefix);
    let duplicate = match (this.0, Timestamp::from_unix_micros(row.created_us).ok()) {
        (Some(at), Some(other)) if !row.follows => possible_duplicate((at, this.1), (other, &row.subject)),
        _ => false,
    };
    Some(Recent {
        number,
        subject: neutralize_bidi(&row.subject),
        status: crate::inbox::status_key(&row.status)?,
        open: row.in_progress,
        unconfirmed: row.unconfirmed,
        assignee: neutralize_bidi(row.assignee_name.as_deref().unwrap_or_default()),
        duplicate,
        follows: row.follows,
    })
}
