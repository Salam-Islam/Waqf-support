//! Rapprochement d'une boîte avec le registre des emails reçus (P2-T10b, EMAIL §4.7), la partie pure : quels emails
//! présents dans la boîte sont des écarts, et la date de la recherche IMAP. La lecture de la boîte et de la base est
//! ailleurs (`mail`, `store::reconcile`) ; rien ici ne voit une adresse, un sujet ou un contenu.

use crate::limits::{
    RECONCILE_FETCH_BATCH, RECONCILE_MAX_SPAN, RECONCILE_MAX_UIDS, RECONCILE_OVERLAP, RECONCILE_PERIOD,
};
use crate::mailbox::{ImapUid, MailCursor, SourceError, UidValidity};
use crate::timestamp::Timestamp;

/// Un dossier de la boîte listé sur la période : son UIDVALIDITY et, pour chaque email, son UID, son `Message-ID`
/// normalisé comme à la réception (sans `<>`, partie droite en minuscules) s'il en a un, et sa date d'arrivée dans la
/// boîte (`INTERNALDATE`) si le serveur la donne. `last_uid` : le plus grand UID du dossier entier (UIDNEXT − 1), même
/// hors de la période, si le serveur le donne et que le dossier n'est pas vide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub uid_validity: UidValidity,
    pub last_uid: Option<ImapUid>,
    pub emails: Vec<(ImapUid, Option<String>, Option<Timestamp>)>,
}

/// Ce que la base sait d'un email listé : une ligne du registre sous cet UID, ou un email reçu avec ce `Message-ID`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub uid: ImapUid,
    pub registered: bool,
    pub known_message_id: bool,
    /// Arrivée dans la boîte ; `Timestamp::EPOCH` quand le serveur ne l'a pas donnée (le plus prudent).
    pub arrived: Timestamp,
}

/// Résultat de la comparaison d'un dossier.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compared {
    /// Emails que la relève a dépassés sans les inscrire : des écarts.
    pub missing: Vec<ImapUid>,
    /// Emails pas encore relevés (UID après le curseur, ou dossier renuméroté) : normal, pas un écart.
    pub pending: u32,
    /// Repère des emails pas encore relevés : la période du rapport suivant ne commence pas après leur arrivée.
    pub mark: Option<PendingMark>,
}

/// Repère des emails d'un dossier pas encore relevés : leur UIDVALIDITY, le plus grand de leurs UID (tant que la relève
/// ne l'a pas dépassé, il en reste) et l'arrivée du plus ancien.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingMark {
    pub uid_validity: UidValidity,
    pub last_uid: ImapUid,
    pub since: Timestamp,
}

impl PendingMark {
    fn join(self, other: PendingMark) -> PendingMark {
        PendingMark { last_uid: self.last_uid.max(other.last_uid), since: self.since.min(other.since), ..self }
    }
}

/// Repère d'un dossier pour ce rapport : celui de sa liste (`fresh`), joint à celui du rapport précédent que la relève
/// n'a pas encore dépassé (`held`). `held` est gardé même si ses emails ne sont plus listés (sortis de la recherche).
/// Un dossier listé sous une autre UIDVALIDITY (renuméroté) garde l'arrivée de `held`, rattachée à la nouvelle
/// numérotation : ses anciens UID ne disent plus rien, il prend le plus grand UID du dossier (UIDNEXT − 1, à défaut le
/// plus grand listé, à défaut 1). Enfin, le repère tombe si le curseur de la relève, lu dans le même instantané, l'a
/// déjà dépassé (même UIDVALIDITY, dernier UID au moins le sien).
pub fn carry(
    listing: &Listing,
    cursor: Option<MailCursor>,
    fresh: Option<PendingMark>,
    held: Option<PendingMark>,
) -> Option<PendingMark> {
    let validity = listing.uid_validity;
    let held = match held {
        Some(held) if held.uid_validity != validity => {
            let listed = listing.emails.iter().map(|(uid, _, _)| *uid).max();
            listing.last_uid.max(listed).or(ImapUid::new(1)).map(|last_uid| PendingMark {
                uid_validity: validity,
                last_uid,
                since: held.since,
            })
        }
        held => held,
    };
    // `fresh` vient du dossier listé : même UIDVALIDITY que `held`, rattaché au besoin.
    let mark = match (fresh, held) {
        (Some(fresh), Some(held)) => Some(fresh.join(held)),
        (fresh, held) => fresh.or(held),
    };
    mark.filter(|mark| {
        !cursor.is_some_and(|c| c.uid_validity == mark.uid_validity && c.last_uid >= mark.last_uid.get())
    })
}

/// Un email de la boîte est un écart quand la relève l'a déjà dépassé (même UIDVALIDITY que le curseur, UID au plus le
/// dernier relevé), qu'il n'a pas de ligne au registre sous son UID et que son `Message-ID` n'est pas celui d'un email
/// déjà reçu. Ce dernier point écarte la copie qu'une personne déplace d'un dossier à l'autre (des indésirables vers la
/// réception) : le registre ignore un brut identique à un brut déjà inscrit, mais son `Message-ID` est connu.
pub fn compare(validity: UidValidity, cursor: Option<MailCursor>, seen: &[Seen]) -> Compared {
    let passed = |uid: ImapUid| cursor.as_ref().is_some_and(|c| c.uid_validity == validity && uid.get() <= c.last_uid);
    let mut compared = Compared::default();
    for email in seen {
        if !passed(email.uid) {
            compared.pending = compared.pending.saturating_add(1);
            let mark = PendingMark { uid_validity: validity, last_uid: email.uid, since: email.arrived };
            compared.mark = Some(compared.mark.map_or(mark, |held| held.join(mark)));
        } else if !email.registered && !email.known_message_id {
            compared.missing.push(email.uid);
        }
    }
    compared
}

/// Période couverte par un rapport : depuis `since` ; `partial` quand elle a dû être raccourcie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub since: Timestamp,
    pub partial: bool,
}

/// La période du rapport fait à `now` : depuis `start` (dernier rapport abouti, ou premier rapport de la boîte) moins
/// `RECONCILE_OVERLAP`, ou la dernière `RECONCILE_PERIOD` pour un premier rapport ; jamais avant `RECONCILE_MAX_SPAN`.
/// Ne peut pas échouer : un début inconnu (`EPOCH`, arrivée sans date) donne le plafond, partiel.
pub fn window(now: Timestamp, start: Option<Timestamp>) -> Window {
    let since = match start {
        Some(start) => start.checked_sub(RECONCILE_OVERLAP),
        None => now.checked_sub(RECONCILE_PERIOD),
    };
    let floor = now.checked_sub(RECONCILE_MAX_SPAN).unwrap_or(Timestamp::EPOCH);
    match since {
        Ok(since) if since >= floor => Window { since, partial: false },
        _ => Window { since: floor, partial: true },
    }
}

/// Date de la recherche `SINCE` pour une période qui commence à `since` : un jour plus tôt, car le serveur compte les
/// jours dans son propre fuseau.
pub fn search_date(since: Timestamp) -> Option<String> {
    imap_date(since.checked_sub(std::time::Duration::from_hours(24)).ok()?)
}

/// Les ensembles d'UID des commandes `FETCH` : seulement les UID donnés, au plus `RECONCILE_FETCH_BATCH` par commande.
pub fn fetch_sets(uids: &[u32]) -> Vec<String> {
    uids.chunks(RECONCILE_FETCH_BATCH)
        .map(|chunk| chunk.iter().map(u32::to_string).collect::<Vec<_>>().join(","))
        .collect()
}

/// Borne de la lecture d'un dossier : plus de `RECONCILE_MAX_UIDS` emails sur la période, et rien n'est lu (un rapport
/// partiel ferait croire à des écarts, ou les cacherait).
pub fn check_listed(count: usize) -> Result<(), SourceError> {
    if count > RECONCILE_MAX_UIDS { Err(SourceError::TooMany) } else { Ok(()) }
}

/// Date de la recherche IMAP `SINCE` (RFC 3501 : `1-Feb-2026`, jour UTC) pour l'instant `at`.
pub fn imap_date(at: Timestamp) -> Option<String> {
    // Jours depuis le 1er janvier 1970, puis date civile (algorithme « civil_from_days » de Howard Hinnant).
    let days = at.as_unix_micros().div_euclid(86_400_000_000) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let name = match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => return None,
    };
    Some(format!("{day}-{name}-{year}"))
}
