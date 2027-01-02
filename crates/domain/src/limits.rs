//! Toutes les limites chiffrées du produit : une constante par limite, jamais de nombre magique ailleurs.
//! Tailles en octets, exprimées avec `KIB` et `MIB` (unités binaires).

use std::time::Duration;

pub const KIB: usize = 1024;
pub const MIB: usize = 1024 * KIB;

// Email entrant (`EMAIL.md` §2, étape 1).
pub const MAX_RAW_EMAIL_BYTES: usize = 25 * MIB;
/// Âge d'un fichier temporaire de contenu au-delà duquel son écriture est morte (elle dure quelques secondes).
pub const BLOB_TEMP_MAX_AGE: Duration = Duration::from_hours(1);
/// Expéditeur gardé tel que reçu, en octets : sous la taille d'une entrée d'index de PostgreSQL (environ 2 700).
pub const FROM_MAX_BYTES: usize = 998;
pub const MAX_MIME_DEPTH: usize = 20;
pub const MAX_MIME_PARTS: usize = 200;
pub const MAX_HEADERS_BYTES: usize = MIB;

// Relève d'une boîte (P1-T1) : un lot tient en mémoire, quelle que soit la taille de la boîte.
pub const INGEST_BATCH_MAX_MESSAGES: usize = 20;
pub const INGEST_BATCH_MAX_BYTES: usize = 32 * MIB;
/// Emails gardés par `MemorySource` (tests et simulation), tous dossiers confondus.
pub const MEMORY_SOURCE_MAX_MESSAGES: usize = 10_000;
/// Boîtes activées relevées par une instance : au-delà, le démarrage est refusé plutôt que d'en ignorer une.
pub const MAX_MAILBOXES: usize = 50;
/// Boîtes montrées dans les réglages, en service ou non (P2-T38c).
pub const MAILBOX_LIST_MAX: usize = 200;
/// Réglages des boîtes relus par la relève (P2-T38c) : une boîte ajoutée ou changée à l'écran est prise en compte dans ce délai.
pub const MAILBOX_RELOAD_INTERVAL: Duration = Duration::from_secs(30);
/// Job de réception (P1-T2) : au moins ce délai entre deux cycles de relève, même si la source rend la main tout de suite.
pub const INGEST_MIN_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Attente maximale après des échecs répétés (le délai double à chaque échec, à partir du délai minimal).
pub const INGEST_MAX_BACKOFF: Duration = Duration::from_secs(300);
/// Lots relevés d'un dossier par cycle : une boîte très remplie est rattrapée sur plusieurs cycles.
pub const INGEST_MAX_BATCHES_PER_CYCLE: usize = 50;
/// Traitement des emails stockés (P1-T5c) : emails lus par lot, et essais avant l'issue `failed` (alerte, brut gardé).
pub const PROCESS_BATCH_MAX: u16 = 50;
pub const PROCESS_MAX_ATTEMPTS: u32 = 3;
/// Débuts de traitement d'un même email restés sans retour (processus mort en le traitant) avant l'issue `failed`, sans
/// relecture du brut (P1-T18c). Compte durable en base ; un traitement qui revient, même en erreur, n'y reste pas.
/// Doit rester sous 100 (`CHECK` de la table `inbound_starts`).
pub const PROCESS_MAX_STARTS: u32 = 3;
/// Email canari (P2-T17) : taille du jeton aléatoire d'une sonde, en octets. Il tient en hexadécimal dans le sujet.
pub const CANARY_TOKEN_BYTES: usize = 32;
/// Email canari : une sonde part de chaque boîte à ce rythme.
pub const CANARY_PERIOD: Duration = Duration::from_hours(1);
/// Email canari : temps laissé à une sonde pour revenir. Au-delà, elle est « perdue » et le canari le signale. Large
/// exprès : un fournisseur qui retarde une livraison de quelques minutes ne doit pas donner une fausse alerte.
pub const CANARY_MAX_DELAY: Duration = Duration::from_mins(15);
/// Email canari : pause entre deux passages de la tâche (verdict, envoi s'il est dû, purge).
pub const CANARY_POLL_INTERVAL: Duration = Duration::from_secs(60);
/// Email canari : le verdict ne juge que les sondes envoyées depuis moins longtemps que cela : après une extinction ou
/// un arrêt long, une vieille sonde jamais revenue ne déclenche pas d'alerte avant que la sonde neuve ait eu sa chance.
pub const CANARY_VERDICT_WINDOW: Duration = Duration::from_hours(2);
/// Email canari : les sondes plus vieilles (7 jours) sont supprimées (table bornée : une sonde par heure et par boîte).
pub const CANARY_KEEP: Duration = Duration::from_hours(168);
/// Rapprochement de chaque boîte avec le registre des emails reçus (P2-T10b) : un rapport par boîte et par période, sur
/// les emails arrivés dans la boîte depuis le début de la veille (la recherche IMAP `SINCE` compte en jours).
pub const RECONCILE_PERIOD: Duration = Duration::from_hours(24);
/// Rapprochement : pause entre deux passages de la tâche (un rapport impossible est retenté au passage suivant).
pub const RECONCILE_POLL_INTERVAL: Duration = Duration::from_hours(1);
/// Rapprochement : UID lus au plus par dossier et par rapport ; au-delà, le rapport est impossible (et le dit).
pub const RECONCILE_MAX_UIDS: usize = 2_000;
/// Rapprochement : écarts gardés au plus par sorte et par rapport (les nombres, eux, sont exacts jusqu'à cette borne).
pub const RECONCILE_MAX_GAPS: u32 = 200;
/// Rapprochement : un email stocké sans issue depuis moins longtemps que cela est en cours de traitement, pas en écart.
pub const RECONCILE_UNPROCESSED_GRACE: Duration = Duration::from_hours(1);
/// Rapprochement : les rapports plus vieux (90 jours) sont supprimés, avec leurs écarts (table bornée).
pub const RECONCILE_KEEP: Duration = Duration::from_hours(2_160);
/// Rapprochement : chaque rapport repart du précédent abouti moins cette marge (plus longue que la grâce ci-dessus),
/// pour qu'un email arrivé juste avant un rapport soit revu par le suivant.
pub const RECONCILE_OVERLAP: Duration = Duration::from_hours(2);
/// Rapprochement : un rapport ne remonte jamais plus loin (après une longue panne, il le dit : `partial`).
pub const RECONCILE_MAX_SPAN: Duration = Duration::from_hours(72);
/// Rapprochement : UID par commande `FETCH` (seulement ceux que `SEARCH` a rendus).
pub const RECONCILE_FETCH_BATCH: usize = 200;
/// Rapprochement : au-delà de ce temps, un passage ne commence plus de boîte (les autres attendent le suivant). Avec 50
/// boîtes injoignables à 120 s chacune, il tient dans `TASK_STALL_GRACE`. Ce n'est pas une garantie : la boîte commencée
/// juste avant le budget peut encore durer (connexion, `EXAMINE`, `SEARCH` et dix `FETCH` à 120 s chacun, par dossier) ;
/// une boîte aussi lente fait dire la tâche muette, ce qui mérite d'être vu.
pub const RECONCILE_PASS_BUDGET: Duration = Duration::from_mins(20);
/// Rapprochement : une boîte activée sans rapport abouti depuis cette durée (une période et deux passages de marge)
/// est en retard : alerte `rapprochement_en_retard`.
pub const RECONCILE_OVERDUE: Duration = Duration::from_hours(26);
/// Archivage des vieux emails de la boîte (P2-T16) : pause entre deux passages.
pub const MAILBOX_ARCHIVE_PERIOD: Duration = Duration::from_hours(1);
/// Archivage : âge minimal réglable, en mois : l'équipe retrouve toujours les emails récents dans la réception.
pub const MAILBOX_ARCHIVE_MIN_MONTHS: u32 = 3;
/// Archivage : emails déplacés par commande, et au plus par boîte et par passage (la suite au passage suivant).
pub const MAILBOX_ARCHIVE_BATCH: usize = 100;
pub const MAILBOX_ARCHIVE_PASS_MAX: usize = 2_000;
/// Archivage : au-delà de ce temps, un passage ne commence plus ni boîte ni lot.
pub const MAILBOX_ARCHIVE_BUDGET: Duration = Duration::from_mins(20);
/// Brouillon d'une réponse (P1-T12f) : oublié 30 jours après son dernier enregistrement.
pub const DRAFT_KEEP: Duration = Duration::from_hours(720);
/// Brouillons oubliés par passage de purge, au plus (la suite au passage suivant).
pub const DRAFT_PURGE_BATCH_MAX: i64 = 1_000;
/// Brouillons : pause entre deux passages de la purge.
pub const DRAFT_PURGE_INTERVAL: Duration = Duration::from_hours(1);
/// Traces d'accès (audit du 22 déc. 2026) : une session finie (expirée ou révoquée) et une invitation expirée, utilisée ou
/// non, sont oubliées après ce délai. La dernière session de chaque compte reste (dernière activité, revue des accès).
pub const ACCESS_TRACE_KEEP: Duration = Duration::from_hours(720);
/// Traces d'accès oubliées par passage, au plus, de chaque sorte (la suite au passage suivant).
pub const ACCESS_PURGE_BATCH_MAX: i64 = 1_000;
/// Traces d'accès : pause entre deux passages de la purge.
pub const ACCESS_PURGE_INTERVAL: Duration = Duration::from_hours(1);
/// Effacement d'un contact (P2-T8b) : la tâche `effacement` passe toutes les `ERASURE_POLL_INTERVAL`. À chaque passage,
/// au plus `ERASURE_BATCH_MAX` identifiants copiés dans la liste hors base et contenus supprimés du stockage (la suite
/// au passage suivant) ; le rejeu essaie chaque contact de la liste pas encore effacé, borné par la liste.
///
/// La liste ne dépasse pas `ERASURE_LIST_MAX_BYTES` (4 Mio, environ 31 000 empreintes ou 38 000 contacts) : au-delà, un
/// ajout est refusé avec une alerte, et ce qui y est déjà se rejoue toujours ; jamais tronquée.
pub const ERASURE_POLL_INTERVAL: Duration = Duration::from_secs(60);
pub const ERASURE_BATCH_MAX: u16 = 100;
pub const ERASURE_LIST_MAX_BYTES: usize = 4 * MIB;
/// Durées de conservation réglables (P2-T8b4, `[retention]`), en jours. Planchers : le brut survit aux 35 jours de
/// sauvegardes, avec une marge (toute sauvegarde contient alors la ligne du registre d'un brut purgé, donc une boîte relue après
/// une restauration ne le ressuscite pas) ; un fichier envoyé reste au moins trois mois
/// après la clôture. La base refuse aussi, à un jour près (migration 0095).
pub const RAW_RETENTION_MIN_DAYS: u32 = 45;
pub const SENT_FILE_RETENTION_MIN_DAYS: u32 = 90;
pub const RETENTION_MAX_DAYS: u32 = 3_650;
/// Les autres durées réglables (P2-T40b) : planchers en jours, plafond en mois pour ce que gardent les listes du bot.
pub const KEPT_MIN_DAYS: u32 = 30;
pub const KEPT_MAX_MONTHS: u32 = 120;
/// Anonymisation des vieilles demandes (P2-T8b5) : durée la plus courte qu'on puisse choisir (rien ne revient), et celle que
/// l'écran propose quand on coche l'option.
pub const ANONYMISE_MIN_MONTHS: u32 = 6;
pub const ANONYMISE_USUAL_MONTHS: u32 = 24;
/// Anonymisation : personnes par passage. Peu, car chacune met plusieurs fichiers dans la file des contenus à supprimer, où ceux
/// d'un effacement demandé prennent leur tour. Pauses : celles de la rétention.
pub const ANONYMISE_BATCH_MAX: u16 = 20;
/// Rétention : bruts, et autant de fichiers envoyés, marqués par passage. Deux fois ce nombre reste sous `ERASURE_BATCH_MAX`,
/// au même rythme : la file des contenus à supprimer se vide à chaque passage, et le fichier d'un contact effacé, qui
/// prend son tour, attend au plus un passage de plus (sauf fichiers qui résistent, repris à chaque passage).
pub const RETENTION_BATCH_MAX: u16 = 40;
/// Rétention : pause après un lot plein ou un échec, et pause quand il ne reste rien à faire (ou à l'essai). Une heure :
/// une durée changée dans l'application s'applique dans l'heure (P2-T8a).
pub const RETENTION_BATCH_PAUSE: Duration = Duration::from_secs(60);
pub const RETENTION_PERIOD: Duration = Duration::from_hours(1);
/// Export complet (P2-T13b) : contenus (emails bruts, fichiers) au plus. Seules leurs empreintes, 32 octets chacune, sont
/// tenues en mémoire ; au-delà, l'export est refusé en entier, jamais tronqué.
pub const FULL_EXPORT_FILES_MAX: usize = 1_000_000;
/// Taille d'un export complet (P2-T13d), au plus ; au-delà, il est refusé en entier.
pub const FULL_EXPORT_MAX_BYTES: u64 = 200 * 1024 * 1024 * 1024;
/// Place qui reste toujours libre sur le disque pendant un export : un disque plein arrêterait PostgreSQL.
pub const FULL_EXPORT_FREE_MIN_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// La place libre est relue à chaque fois que l'export a écrit autant.
pub const FULL_EXPORT_FREE_CHECK_BYTES: u64 = 64 * 1024 * 1024;
/// Contenus que le disque ne sait plus lire, au plus : au-delà, c'est le stockage qui est en panne et l'export s'arrête.
pub const FULL_EXPORT_UNREADABLE_MAX: usize = 100;
/// Durée de garde d'une copie complète, toutes les données en clair : une protection, pas un réglage.
pub const FULL_EXPORT_KEEP: Duration = Duration::from_hours(7 * 24);
/// Ménage des copies complètes, et signe de vie pendant une longue copie.
pub const FULL_EXPORT_SWEEP_INTERVAL: Duration = Duration::from_mins(1);
/// Une copie notée en préparation depuis plus longtemps, alors qu'aucune ne s'écrit, n'a plus personne pour la finir.
pub const FULL_EXPORT_ORPHAN_AFTER: Duration = Duration::from_mins(2);
/// La page relit l'état d'une copie en préparation.
pub const FULL_EXPORT_REFRESH_SECS: u64 = 5;
/// Import complet (P2-T13c) : une ligne d'un fichier, tenue en mémoire. La plus grosse est une image d'article, écrite en
/// hexadécimal ; au-delà, l'import est refusé en entier.
pub const FULL_IMPORT_LINE_MAX_BYTES: usize = 256 * MIB;
/// Le même, pour `manifest.json`.
pub const FULL_IMPORT_MANIFEST_MAX_BYTES: usize = MIB;
/// Export des données d'un contact (P2-T8b3) : au-delà d'une borne, l'export est refusé en entier, jamais tronqué. Messages
/// (et demandes), texte des messages gardé en mémoire, fichiers copiés, et taille totale du dossier.
pub const CONTACT_EXPORT_MESSAGES_MAX: usize = 20_000;
pub const CONTACT_EXPORT_TEXT_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const CONTACT_EXPORT_FILES_MAX: usize = 10_000;
pub const CONTACT_EXPORT_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Le même export depuis l'écran (P2-T8b6) : l'archive est faite en mémoire, dans un conteneur plafonné à 1 Gio qui sert
/// aussi l'équipe. Au-delà, la page renvoie vers la commande du serveur. Un seul à la fois, téléchargement compris.
pub const CONTACT_EXPORT_SCREEN_MESSAGES_MAX: usize = 5_000;
pub const CONTACT_EXPORT_SCREEN_TEXT_MAX_BYTES: u64 = 8 * 1024 * 1024;
pub const CONTACT_EXPORT_SCREEN_FILES_MAX: usize = 1_000;
pub const CONTACT_EXPORT_SCREEN_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const CONTACT_EXPORT_SCREENS_AT_ONCE: usize = 1;
/// Passages de suite où un contact à effacer de nouveau est refusé (réponse en file, email en cours) avant une alerte
/// (P2-T8b, relecture de la PR 299) : une heure au rythme de `ERASURE_POLL_INTERVAL`, puis toutes les heures.
pub const ERASURE_BUSY_ALERT_PASSES: u32 = 60;
/// Fiches « ombres » d'une personne effacée, effacées à la suite par la tâche `effacement` : au plus tant par passage.
/// N'importe qui en crée une par email usurpé : leur nombre n'est pas à nous.
pub const ERASURE_FOLLOWUPS_MAX: u16 = 500;
/// Relève et traitement attendent le premier passage de la tâche `effacement` ; ils le vérifient à ce rythme.
pub const ERASURE_GATE_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Passages refusés par la base (pas une coupure) avant qu'ils démarrent quand même, avec l'alarme : cinq minutes.
pub const ERASURE_GATE_MAX_FAILURES: u32 = 5;
/// Passages où `/tasksz` garde l'alarme après une liste perdue puis refaite (P2-T8b8) : une heure au rythme de
/// `ERASURE_POLL_INTERVAL`, pour qu'une sonde espacée la voie.
pub const ERASURE_RELIST_ALERT_PASSES: u32 = 60;
/// Empreinte de l'audit hors serveur (P2-T18) : un envoi par jour.
pub const AUDIT_ANCHOR_PERIOD: Duration = Duration::from_hours(24);
/// Empreinte de l'audit : pause entre deux passages de la tâche (un envoi raté est retenté au passage suivant).
pub const AUDIT_ANCHOR_POLL_INTERVAL: Duration = Duration::from_hours(1);
/// Rapprochement et empreinte de l'audit : premier nouvel essai d'un passage que la base a empêché, puis le double à chaque échec, jusqu'à
/// la pause normale (un passage peut échouer après son envoi : sans cela, un email partirait chaque minute). Au redémarrage du serveur, l'application
/// part avant la base : attendre une heure laisserait `/tasksz`, donc l'alerte extérieure (P2-T7c), en panne tout ce temps.
pub const DATABASE_RETRY_INTERVAL: Duration = Duration::from_mins(1);
/// Empreinte de l'audit : le contrôle relit les dernières empreintes parties (400 : plus d'un an d'envois quotidiens).
pub const AUDIT_ANCHORS_CHECKED: u32 = 400;
/// Email canari : au-delà de cet âge, une sonde jamais revenue n'est plus reconnue. Un email qui porterait son jeton
/// devient une demande ordinaire, visible des agents.
pub const CANARY_PROBE_MAX_AGE: Duration = Duration::from_hours(24);
/// Contrôle de la file des emails à traiter face au registre (audit du 22 déc. 2026, B9) : au démarrage, puis à ce rythme.
pub const QUEUE_CHECK_INTERVAL: Duration = Duration::from_hours(24);
/// Âge à partir duquel un email stocké sans issue et absent de la file est une anomalie ; aussi l'attente avant un nouveau
/// contrôle quand le dernier a échoué ou a rempli son lot.
pub const QUEUE_CHECK_GRACE: Duration = Duration::from_hours(1);
/// Emails remis en file par contrôle, au plus.
pub const QUEUE_CHECK_BATCH_MAX: u16 = 1_000;
/// Pause entre deux lots du traitement quand le précédent n'était pas plein.
pub const PROCESS_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// À l'arrêt d'`app` (P1-T1d) : délai laissé à la relève pour finir son cycle ; au-delà, elle est interrompue
/// comme par une panne (l'ordre COMMIT puis `\Seen` le tolère).
pub const INGEST_SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
/// À l'arrêt d'`app` : délai laissé à la tâche d'envoi pour finir l'email en cours, soit la plus longue session SMTP plus
/// le temps de noter l'issue. Coupé avant, l'envoi finirait « résultat inconnu » alors que l'email est peut-être parti.
pub const SEND_SHUTDOWN_GRACE: Duration = Duration::from_secs(SMTP_SESSION_MAX_SECS + 10);
/// À l'arrêt d'`app` : délai laissé aux requêtes web en cours (celui d'une requête SQL), pendant que les tâches finissent.
pub const WEB_SHUTDOWN_GRACE: Duration = DB_STATEMENT_TIMEOUT;
/// À la fin du processus : délai laissé aux travaux bloquants (disque, échange avec `render`) avant de quitter. L'arrêt
/// complet dure donc au plus `SEND_SHUTDOWN_GRACE` plus ce délai : `stop_grace_period` de Docker doit le dépasser.
pub const BLOCKING_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// Tâche de fond morte (panique, erreur) : attente avant sa relance (P1-T18). Fixe : une panne qui dure donne une
/// ligne d'erreur par période, sans jamais saturer les journaux ni la base.
pub const TASK_RESTART_DELAY: Duration = Duration::from_secs(30);
/// Battement (P1-T18b) : temps laissé à une boucle pour finir un tour, en plus de l'attente qu'elle a annoncée.
/// Au-delà, la sonde interne la dit muette. Large exprès, car une fausse alerte use la confiance dans la sonde : un tour
/// normal mais long tient dedans (première relève d'une boîte chargée, 2 000 emails, environ 20 min). Les lots d'envoi, de
/// traitement et de copie d'images battent aussi avant chaque élément : 20 envois de 240 s ne la dépassent pas. Un serveur de messagerie qui répond chaque fois juste sous son
/// délai peut encore la dépasser : c'est alors une lenteur qui mérite d'être vue.
pub const TASK_STALL_GRACE: Duration = Duration::from_mins(60);
/// Réveil des demandes reportées (P2-T4a) : un passage par `WAKE_POLL_INTERVAL`, qui lit les échéances passées par
/// pages de `WAKE_BATCH_MAX`, au plus `WAKE_PASS_PAGES_MAX` pages (10 000 demandes). En marche normale, un report se
/// réveille donc dans la minute qui suit son échéance.
pub const WAKE_BATCH_MAX: u16 = 100;
pub const WAKE_PASS_PAGES_MAX: u16 = 100;
pub const WAKE_POLL_INTERVAL: Duration = Duration::from_secs(60);
/// Auto-résolution et auto-clôture (P2-T4, F-CONV-4), en durées écoulées UTC : une demande en attente du client
/// depuis `AUTO_RESOLVE_AFTER` passe à Résolue ; une demande résolue depuis `AUTO_CLOSE_AFTER` passe à Fermée.
/// La tâche `echeances` les applique au même rythme et par les mêmes pages bornées que le réveil (`WAKE_*`).
pub const AUTO_RESOLVE_AFTER: Duration = Duration::from_hours(168);
pub const AUTO_CLOSE_AFTER: Duration = Duration::from_hours(720);
/// Bornes des délais réglables (P2-T4c, `auto_resolve_hours`, `auto_close_hours`), en heures. Le plancher évite qu'un
/// réglage trop court résolve ou ferme en masse au premier passage (la clôture est irréversible).
pub const AUTO_RESOLVE_MIN_HOURS: u32 = 24;
pub const AUTO_CLOSE_MIN_HOURS: u32 = 168;
pub const AUTO_DELAY_MAX_HOURS: u32 = 8_760;
/// Objectifs SLA par défaut (F-SLA-1), comptés depuis l'ouverture de la demande, en durées écoulées UTC.
pub const SLA_FIRST_RESPONSE_DEFAULT: Duration = Duration::from_hours(24);
pub const SLA_RESOLUTION_DEFAULT: Duration = Duration::from_hours(72);
/// Un objectif réglé va de 1 h à `SLA_TARGET_MAX_HOURS` (un an).
pub const SLA_TARGET_MAX_HOURS: u32 = 8_760;
/// Avis « délai proche » à l'agent assigné (P2-T12a) : quand il reste un quart du délai de la politique…
pub const SLA_WARNING_DIVISOR: u32 = 4;
/// … et jamais moins de ce temps.
pub const SLA_WARNING_MIN: Duration = Duration::from_mins(15);
/// Avis mis en file au plus par passage de la tâche `echeances` ; le reste attend le passage suivant.
pub const SLA_WARNING_BATCH_MAX: u16 = 100;
/// IMAP (P1-T1b) : délai de toute commande (connexion comprise), puis repli en scrutation quand IDLE ne dit rien.
pub const IMAP_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
pub const IMAP_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// UID demandés par commande de relève : jamais `n:*`, dont la réponse grandit avec la boîte (audit du 7 déc., S7).
pub const IMAP_UID_WINDOW: u32 = 200;
/// Email que le serveur n'arrive pas à rendre : la relève l'attend ce temps au moins avant de le dépasser en le signalant
/// (audit du 22 déc. 2026, E3). Une panne plus courte ne fait donc sauter aucun email.
pub const IMAP_UNREADABLE_PATIENCE: Duration = Duration::from_mins(30);
/// Dossier dont la relève reste arrêtée : le journal le redit à ce rythme.
pub const INGEST_STUCK_REMINDER: Duration = Duration::from_hours(24);
/// Octets lus par commande au-delà de l'email lui-même (en-têtes de réponse IMAP).
pub const IMAP_RESPONSE_SLACK_BYTES: usize = 64 * KIB;
/// Nom d'un secret (`mailboxes.secret_ref`, même borne en SQL).
pub const SECRET_NAME_MAX_BYTES: usize = 64;

/// Essais d'envoi au total : 1 essai initial + 4 relances (`ARCHITECTURE.md` §7).
pub const OUTBOX_MAX_ATTEMPTS: u32 = 5;

/// Charge utile d'un événement de conversation : identifiants et énumérations seulement (contrainte SQL de `DATA_MODEL.md`).
pub const EVENT_PAYLOAD_MAX_BYTES: usize = 16 * KIB;

// Formulaire de contact (SPEC F-WIDGET-3).
/// Nom d'une pièce jointe après nettoyage, extension comprise, en octets UTF-8 (P1-T7) : sous les 255 octets
/// qu'accepte un système de fichiers.
pub const ATTACHMENT_NAME_MAX_BYTES: usize = 200;
/// Octets lus au début d'une pièce jointe pour reconnaître son type (P1-T7).
pub const ATTACHMENT_SNIFF_BYTES: usize = 64;
/// Pièces jointes lues pour la page d'une demande (P1-T7c1) : au-delà, les dernières ne sont pas listées.
pub const ATTACHMENTS_SHOWN_MAX: usize = 400;
/// Pièces jointes purgées par passage, et pause entre deux passages.
pub const ATTACHMENT_PURGE_BATCH_MAX: u16 = 100;
pub const ATTACHMENT_PURGE_INTERVAL: Duration = Duration::from_hours(1);
/// Copie reconstruite d'une image (P1-T7b) : pixels décodés au plus (une photo de 48 Mpx tient), côté d'entrée au plus,
/// côté de la copie, et mémoire de décodage. Une bombe de décompression est refusée avant le décodage.
pub const RENDER_MAX_PIXELS: u64 = 50_000_000;
pub const RENDER_MAX_INPUT_SIDE: u32 = 16_384;
pub const RENDER_MAX_SIDE: u32 = 1600;
pub const RENDER_MAX_ALLOC_BYTES: u64 = 400 * 1024 * 1024;
/// Service `render` (P1-T7b2) : durée maximale d'une image (au-delà, le processus s'arrête et redémarre : image
/// illisible), identifiants du dossier d'échange (longueur) et fichiers examinés par passage.
pub const RENDER_TIMEOUT: Duration = Duration::from_secs(30);
/// Le même, pour la page d'un PDF : un document courant prend moins de 0,1 s, un fichier piégé retient la file des images.
pub const RENDER_PDF_TIMEOUT: Duration = Duration::from_secs(10);
pub const RENDER_ID_MAX_CHARS: usize = 64;
pub const RENDER_EXCHANGE_MAX_ENTRIES: usize = 256;
/// Entrées du dossier d'échange parcourues par passage (au plus `RENDER_EXCHANGE_MAX_ENTRIES` requêtes retenues).
pub const RENDER_EXCHANGE_MAX_SCAN: usize = 4096;
pub const RENDER_WORKER_STACK_BYTES: usize = 16 * MIB;
pub const RENDER_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Appel du service par `app` (P1-T7b2b) : images demandées par passage, pause entre deux passages, attente maximale
/// d'une réponse (le délai du service plus une marge) et taille maximale d'une copie lue.
pub const RENDER_BATCH_MAX: u16 = 20;
/// Images essayées avant de reprendre la file au début (un tour), au plus.
pub const RENDER_CYCLE_MAX: usize = 10_000;
/// Essais d'une image dont le service n'a pas répondu (déploiement, panne) avant `error` définitif.
pub const RENDER_MAX_ATTEMPTS: i16 = 3;
/// Images remises en attente par une commande `app images-retry`, au plus (la suite en relançant la commande).
pub const RENDER_RETRY_MAX: u16 = 1_000;
pub const RENDER_JOB_INTERVAL: Duration = Duration::from_secs(15);
pub const RENDER_REQUEST_DEADLINE: Duration = Duration::from_secs(45);
pub const RENDER_ANSWER_MAX_BYTES: usize = 24 * MIB;
/// Vignette de l'aperçu (audit du 22 déc. 2026, R3) : deux fois le cadre de l'écran (160 × 120, `waqf.css`), pour les
/// écrans à double densité, et poids maximal admis par `app` et par la base (migration 0105).
pub const RENDER_THUMBNAIL_WIDTH: u32 = 320;
pub const RENDER_THUMBNAIL_HEIGHT: u32 = 240;
pub const RENDER_THUMBNAIL_MAX_BYTES: usize = 256 * KIB;
/// Antivirus (P1-T7c2) : fichiers analysés par passage, pause entre deux passages, essais avant de renoncer à un fichier,
/// attente d'une réponse (le `MaxScanTime` de `clamd.conf`, 120 s, plus une marge), morceau envoyé, réponse lue au plus.
pub const ANTIVIRUS_BATCH_MAX: u16 = 20;
pub const ANTIVIRUS_JOB_INTERVAL: Duration = Duration::from_secs(30);
pub const ANTIVIRUS_MAX_ATTEMPTS: i16 = 3;
pub const ANTIVIRUS_DEADLINE: Duration = Duration::from_secs(150);
pub const ANTIVIRUS_CHUNK_BYTES: usize = 64 * KIB;
pub const ANTIVIRUS_REPLY_MAX_BYTES: usize = 4 * KIB;
/// Au-delà de cet âge des signatures, plus aucun fichier n'est dit sain : leur mise à jour est en panne.
pub const ANTIVIRUS_SIGNATURES_MAX_AGE: Duration = Duration::from_hours(7 * 24);
pub const WIDGET_MAX_ATTACHMENTS: usize = 3;
pub const WIDGET_MAX_ATTACHMENTS_BYTES: usize = 10 * MIB;
pub const WIDGET_MAX_MESSAGE_CHARS: usize = 5000;
/// Message du formulaire avant nettoyage, en octets : les 5 000 caractères les plus lourds (4 octets) et des blancs autour.
pub const WIDGET_MESSAGE_RAW_MAX_BYTES: usize = 32 * KIB;
/// Preuve de travail du formulaire (P3-T1a) : bits nuls exigés (16 : environ 65 000 hachages en moyenne, soit de l'ordre
/// d'une seconde sur un téléphone, estimation à mesurer en P3-T2) et bornes du réglage.
pub const WIDGET_POW_BITS: u32 = 16;
pub const WIDGET_POW_MIN_BITS: u32 = 8;
pub const WIDGET_POW_MAX_BITS: u32 = 24;
/// Durée de vie d'un défi : le temps de le résoudre et d'envoyer, relances comprises.
pub const WIDGET_POW_VALIDITY: Duration = Duration::from_mins(10);
/// Défi et solution reçus, en octets : au-delà, refusés sans calcul.
pub const WIDGET_POW_CHALLENGE_MAX_BYTES: usize = 128;
pub const WIDGET_POW_SOLUTION_MAX_BYTES: usize = 20;
/// Un défi utilisé reste inscrit ce temps après son échéance, bien plus long que `DB_STATEMENT_TIMEOUT` : une requête
/// lente, vérifiée juste avant l'échéance, ne peut pas le réutiliser après son oubli.
pub const WIDGET_SPENT_GRACE: Duration = Duration::from_hours(1);
/// Défis utilisés, et réponses gardées pour une relance, oubliés par passage de purge, au plus de chaque.
pub const WIDGET_SPENT_PURGE_MAX: u16 = 100;
/// `Idempotency-Key` du formulaire (P3-T1b) : 128 bits en base 64 au moins ; même réponse pendant `IDEMPOTENCY_KEEP`.
pub const IDEMPOTENCY_KEY_MIN_BYTES: usize = 22;
pub const IDEMPOTENCY_KEY_MAX_BYTES: usize = 64;
pub const IDEMPOTENCY_KEEP: Duration = Duration::from_hours(24);
/// Domaines jetables de la liste configurée.
pub const WIDGET_DISPOSABLE_DOMAINS_MAX: usize = 10_000;
/// Débit du formulaire (P3-T1d, F-WIDGET-6), en mémoire et avant toute transaction. Envois et défis demandés, par IP (ou
/// /64 en IPv6) et par réseau (/24 ou /48 : un opérateur mobile y met beaucoup d'abonnés), par `WIDGET_RATE_WINDOW`.
pub const WIDGET_RATE_WINDOW: Duration = Duration::from_mins(10);
pub const WIDGET_RATE_PER_IP: u32 = 10;
pub const WIDGET_RATE_PER_NETWORK: u32 = 60;
pub const WIDGET_RATE_CHALLENGES_PER_IP: u32 = 30;
pub const WIDGET_RATE_CHALLENGES_PER_NETWORK: u32 = 180;
/// Demandes admises (créées, preuve de travail consommée) par heure, en tout
/// (environ 100 demandes par **jour** attendues, tous canaux).
pub const WIDGET_RATE_ADMITTED_WINDOW: Duration = Duration::from_hours(1);
/// Par réseau : un seul ne peut pas épuiser la limite globale.
pub const WIDGET_RATE_ADMITTED_PER_NETWORK: u32 = 30;
pub const WIDGET_RATE_GLOBAL: u32 = 120;
/// Corps d'une demande en JSON : le message le plus lourd (`WIDGET_MESSAGE_RAW_MAX_BYTES`), échappements et champs compris.
pub const WIDGET_BODY_MAX_BYTES: usize = 64 * KIB;
/// Durée d'une requête du formulaire, lecture du corps comprise (hors fichiers joints) : au-delà, elle est abandonnée et sa transaction annulée.
pub const WIDGET_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Fichiers joints à une demande (P3-T3d) : envois reçus en même temps, en tout et par réseau (chacun tient en mémoire jusqu'à deux
/// fois `WIDGET_MAX_ATTACHMENTS_BYTES`, le temps de séparer les fichiers), à part de ceux de l'équipe ; au-delà, 429. Un envoi figé rend sa place après `WIDGET_UPLOAD_STALL_MAX`, un envoi
/// lent après `WIDGET_UPLOAD_MAX` (10 Mio à 57 Kio/s).
pub const WIDGET_UPLOADS_MAX: usize = 6;
pub const WIDGET_UPLOADS_PER_NETWORK: usize = 2;
pub const WIDGET_UPLOAD_STALL_MAX: Duration = Duration::from_secs(15);
pub const WIDGET_UPLOAD_MAX: Duration = Duration::from_mins(3);
/// Volume de fichiers gardés par jour, en Mio commencés, en tout et par réseau : gardés 90 jours (sans réglage), au plus environ 27 Gio ;
/// gardés plus longtemps (P2-T40b), jusqu'à 107 Gio par an.
/// Au-delà, les fichiers sont refusés, jamais une demande sans fichier.
pub const WIDGET_FILES_WINDOW: Duration = Duration::from_hours(24);
pub const WIDGET_FILES_MIB: u32 = 300;
pub const WIDGET_FILES_MIB_PER_NETWORK: u32 = 60;
/// Après un refus, la suite de l'envoi est lue sans être gardée pendant ce temps au plus.
pub const WIDGET_DRAIN_MAX: Duration = Duration::from_secs(5);
/// Sites admis à montrer le formulaire (`widget_origins`), en plus du nôtre.
pub const WIDGET_ORIGINS_MAX: usize = 20;

/// Texte d'un message stocké (contrainte SQL de `DATA_MODEL.md`).
pub const MESSAGE_BODY_MAX_CHARS: usize = 200_000;

// Adresse email (RFC 5321 §4.5.3 : chemin ≤ 256 octets, donc adresse ≤ 254).
pub const EMAIL_MAX_BYTES: usize = 254;
pub const EMAIL_LOCAL_PART_MAX_BYTES: usize = 64;
pub const EMAIL_DOMAIN_MAX_BYTES: usize = 253;
pub const EMAIL_LABEL_MAX_BYTES: usize = 63;

/// Événements produits par une seule commande (un fait, puis le changement de statut) : borne la boucle d'`apply`.
pub const MAX_EVENTS_PER_COMMAND: usize = 2;

/// Tags posés sur une même conversation (borne de `Conversation::tags`).
pub const MAX_TAGS_PER_CONVERSATION: usize = 20;

/// Présence sur une demande (P1-T11c, F-COLLAB-4) : un battement vaut 30 s ; la page en envoie un toutes les 10 s
/// (`PRESENCE_BEAT_SECS`, lu par le gabarit), donc une présence survit à deux battements perdus.
pub const PRESENCE_TTL: Duration = Duration::from_secs(30);
pub const PRESENCE_BEAT_SECS: u64 = 10;
/// Autres agents nommés sur une page (le reste n'est pas affiché).
pub const PRESENCE_SHOWN_MAX: u16 = 10;
/// Présences expirées effacées par battement : chaque battement en écrit au plus une et en efface jusqu'à 100, donc
/// les lignes expirées ne s'accumulent pas tant que des pages sont ouvertes.
pub const PRESENCE_PURGE_MAX: u16 = 100;

// Compteurs stockés en `bigint` (DATA_MODEL.md) : numéro de conversation `<préfixe>-n` et version (verrou optimiste).
pub const CONVERSATION_NUMBER_MAX: u64 = i64::MAX.unsigned_abs();
/// Préfixe des numéros de conversation (`config.toml`, ADR 0014) : 1 à 5 lettres majuscules ASCII.
pub const CONVERSATION_PREFIX_MAX_CHARS: usize = 5;
pub const VERSION_MAX: u64 = i64::MAX.unsigned_abs();

// Horodatages : microsecondes UTC, de 1970-01-01T00:00:00 à 9999-12-31T23:59:59.999999.
pub const TIMESTAMP_MIN_UNIX_MICROS: i64 = 0;
pub const TIMESTAMP_MAX_UNIX_MICROS: i64 = 253_402_300_799_999_999;

// Langue : longueur maximale conseillée d'une étiquette BCP 47 (RFC 5646 §4.4.1) et d'un sous-étiquette.
pub const LOCALE_MAX_BYTES: usize = 35;
pub const LOCALE_SUBTAG_MAX_BYTES: usize = 8;

/// Corps d'une requête HTTP (formulaires de l'interface). Au-delà : 413, avant toute lecture.
pub const HTTP_BODY_MAX_BYTES: usize = MIB;
/// Corps d'une route de connexion, d'invitation ou de passkey : la réponse d'un authentificateur, certificats compris,
/// tient en quelques Kio, et la plupart de ces routes sont ouvertes à tous.
pub const AUTH_BODY_MAX_BYTES: usize = 64 * KIB;

/// Durée de validité d'une invitation d'agent (SPEC F-AUTH-2).
pub const INVITATION_VALIDITY: Duration = Duration::from_hours(48);

/// Enrôlement d'une passkey : délai entre les options envoyées au navigateur et la réponse de l'authentificateur,
/// et nombre d'enrôlements en cours gardés en mémoire (au-delà : refus clair, jamais d'éviction).
pub const ENROLMENT_VALIDITY: Duration = Duration::from_mins(5);
pub const ENROLMENT_PENDING_MAX: usize = 64;

/// Session d'agent (SPEC F-AUTH-4) : refusée après 12 h sans activité, et au plus tard 7 jours après la connexion
/// (règle SQL `session_usable` et contrainte de la migration 0007), ou plus tôt si un propriétaire l'a réglé
/// (`service_settings::SessionRule`). L'activité n'est enregistrée qu'une fois par
/// `SESSION_TOUCH_INTERVAL` (pas d'écriture à chaque requête). Au-delà de `SESSIONS_PER_AGENT_MAX` sessions ouvertes,
/// la plus ancienne est révoquée.
pub const SESSION_IDLE_TIMEOUT: Duration = Duration::from_hours(12);
pub const SESSION_MAX_LIFETIME: Duration = Duration::from_hours(7 * 24);
pub const SESSION_TOUCH_INTERVAL: Duration = Duration::from_mins(5);
pub const SESSIONS_PER_AGENT_MAX: usize = 20;

/// Passkeys d'un agent lues à la connexion (P0-T8b2) : les plus anciennes d'abord, jamais plus.
pub const PASSKEYS_PER_AGENT_MAX: usize = 10;

/// Connexion (P0-T8b2) : au plus `LOGIN_MAX_ATTEMPTS_PER_IP` tentatives par IP (ou par /64 en IPv6) et par fenêtre de
/// `LOGIN_ATTEMPT_WINDOW`, et au plus `LOGIN_MAX_ATTEMPTS_PER_PREFIX` par réseau (/48 en IPv6, /24 en IPv4 ; relecture
/// de sécurité de P0, M1). Pas de limite par compte : une passkey ne se devine pas, et une telle limite permettrait de
/// bloquer un agent. Table des compteurs bornée à `RATE_LIMIT_ENTRIES_MAX` : pleine, elle évince la clé la plus
/// ancienne plutôt que de refuser toute IP nouvelle (M1 : la disponibilité prime, ni passkey ni code de 128 bits ne
/// se devinent).
pub const LOGIN_ATTEMPT_WINDOW: Duration = Duration::from_mins(15);
pub const LOGIN_MAX_ATTEMPTS_PER_IP: u32 = 20;
pub const LOGIN_MAX_ATTEMPTS_PER_PREFIX: u32 = 100;
pub const RATE_LIMIT_ENTRIES_MAX: usize = 4096;

/// Connexion en cours (P0-T8b2) : délai entre les options et la signature, nombre d'états gardés en mémoire (au-delà :
/// refus) dont au plus `LOGIN_PENDING_PER_IP_MAX` par IP, la plus ancienne de l'IP remplacée (M1), et longueur du
/// chemin de retour après connexion (au-delà : retour à l'accueil).
pub const LOGIN_CHALLENGE_VALIDITY: Duration = Duration::from_mins(2);
pub const LOGIN_PENDING_MAX: usize = 4096;
pub const LOGIN_PENDING_PER_IP_MAX: usize = 3;
pub const LOGIN_NEXT_MAX_BYTES: usize = 2 * KIB;

/// Codes de récupération (P0-T8b3, SPEC F-AUTH-3) : `RECOVERY_CODE_COUNT` codes de `RECOVERY_CODE_BYTES` octets
/// aléatoires (128 bits) par agent. Un code n'ouvre qu'une session « recovery » de `RECOVERY_SESSION_VALIDITY`, qui
/// ne sert qu'à ajouter une passkey (contrainte de la migration 0009). Un code saisi de plus de
/// `RECOVERY_CODE_INPUT_MAX_BYTES` octets est refusé avant d'être lu.
pub const RECOVERY_CODE_COUNT: usize = 10;
pub const RECOVERY_CODE_BYTES: usize = 16;
pub const RECOVERY_CODE_INPUT_MAX_BYTES: usize = 64;
/// Connexion par code : en plus de la limite par IP de la connexion, au plus `RECOVERY_MAX_ATTEMPTS_PER_IP_AND_ACCOUNT`
/// essais par couple (IP, adresse) (empreinte HMAC, jamais l'adresse en clair) et par `RECOVERY_ATTEMPT_WINDOW`, que le
/// compte existe ou non. Jamais par adresse seule : qui connaît l'adresse d'un admin bloquerait sa récupération (audit
/// du 9 déc. 2026, M5, décision du propriétaire). Un code fait 128 bits : le deviner reste hors de portée.
pub const RECOVERY_MAX_ATTEMPTS_PER_IP_AND_ACCOUNT: u32 = 5;
pub const RECOVERY_ATTEMPT_WINDOW: Duration = Duration::from_hours(1);
pub const RECOVERY_SESSION_VALIDITY: Duration = Duration::from_mins(15);
/// Lien de remise à zéro d'un accès (`app agent-reset`), à compter de la commande : le temps de le transmettre de vive
/// voix ou par un canal déjà sûr, pas plus.
pub const ACCESS_RESET_VALIDITY: Duration = Duration::from_hours(1);

/// Ré-authentification (P0-T8b4c) : une signature de passkey faite pour la session courante ouvre une seule action
/// sensible (ajout de passkey, nouveaux codes de récupération) pendant au plus `REAUTH_VALIDITY`.
pub const REAUTH_VALIDITY: Duration = Duration::from_mins(5);

/// Connexions simultanées à PostgreSQL ouvertes par l'application.
pub const DB_MAX_CONNECTIONS: u32 = 10;

/// Connexions réservées aux tâches de fond (réception, traitement, envoi, rendu, purge) : un groupe à part, pour qu'une
/// tâche qui s'emballe ne prive jamais le web de connexions, ni l'inverse (audit du 9 déc. 2026, M9).
pub const DB_JOBS_MAX_CONNECTIONS: u32 = 10;
/// Connexions de chaque groupe au rôle de lecture seule (`app_ro`) : un pour l'empreinte du journal d'audit (P2-T18), un
/// pour les chiffres de l'équipe (P2-T6b), donc quatre au plus.
pub const DB_READ_ONLY_MAX_CONNECTIONS: u32 = 2;

/// Durée maximale d'une requête : au-delà, PostgreSQL l'annule (SQLSTATE 57014) au lieu de laisser une connexion prise.
pub const DB_STATEMENT_TIMEOUT: Duration = Duration::from_secs(30);

/// Attente maximale d'un verrou (SQLSTATE 55P03 au-delà) : une ligne tenue ailleurs ne fige pas une requête web.
pub const DB_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
/// La même, pour une migration : pendant qu'elle attend, les requêtes suivantes sur la table attendent derrière elle.
pub const DB_MIGRATE_LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// Transaction ouverte et inactive : PostgreSQL ferme la session au-delà, et ses verrous tombent.
pub const DB_IDLE_IN_TRANSACTION_TIMEOUT: Duration = Duration::from_mins(1);

/// Attente maximale d'une connexion à PostgreSQL (`/readyz` répond 503 au-delà au lieu de rester bloqué).
pub const DB_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);

/// Attente maximale du calcul des retards lancé par un autre écran (P2-T56e) : au-delà, 503 comme faute de connexion. Un calcul
/// prend 0,3 s à dix fois le volume prévu, et un écran en attend deux au plus.
pub const LATE_COUNTS_WAIT: Duration = Duration::from_secs(5);

/// `Retry-After` d'une page refusée faute de connexion libre à la base (P2-T56b), en secondes.
pub const CROWDED_RETRY_SECS: u16 = 5;

/// Nom affiché d'un agent (contrainte SQL de `DATA_MODEL.md`).
pub const AGENT_DISPLAY_NAME_MAX_CHARS: usize = 80;

/// Signature de l'équipe sous le nom de l'agent, par langue (P2-T32b) ; la base tient les mêmes bornes (migration 0120).
pub const TEAM_SIGNATURE_MAX_CHARS: usize = 300;
pub const TEAM_SIGNATURE_MAX_LINES: usize = 4;

/// Nom de l'outil (P2-T35a), qui suit celui de l'agent dans l'expéditeur d'un email ; même borne en base (migration 0154).
pub const TOOL_NAME_MAX_CHARS: usize = 40;

/// L'association (P2-T34) : son nom, son hébergeur et sa messagerie, sur une ligne ; son adresse a les bornes d'une signature.
/// Durée des sauvegardes, en jours. Mêmes bornes en base (migration 0122).
pub const ORGANISATION_LINE_MAX_CHARS: usize = 120;
pub const BACKUP_DAYS_MAX: u16 = 3_650;

// Journal d'audit (DATA_MODEL.md, `audit_log`) : mêmes bornes que les contraintes SQL de la migration 0003.
pub const AUDIT_CODE_MAX_SEGMENTS: usize = 4;
pub const AUDIT_CODE_SEGMENT_MAX_BYTES: usize = 32;
pub const AUDIT_DETAILS_MAX_ENTRIES: usize = 16;
pub const AUDIT_DETAILS_MAX_BYTES: usize = 4 * KIB;
/// Lignes d'un export d'audit (au-delà, l'export suivant reprend la suite).
pub const AUDIT_EXPORT_MAX_ROWS: usize = 100_000;
/// Taille d'un fichier d'export d'audit, signature comprise : borne la mémoire de l'export et de sa vérification.
pub const AUDIT_EXPORT_MAX_BYTES: usize = 32 * MIB;
/// Lignes lues par requête pendant un export (la mémoire ne dépend pas du nombre de lignes en attente).
pub const AUDIT_EXPORT_PAGE_ROWS: usize = 1_000;
/// Entrées du journal par page de `/admin/audit` (P2-T24).
pub const AUDIT_PAGE_MAX: u16 = 50;
/// Comptes proposés par le filtre « acteur » du journal (P2-T24).
pub const AUDIT_ACTORS_MAX: u16 = 200;
/// Exports du journal par compte et par fenêtre (P2-T24) : au-delà, refus sans lecture ni ligne d'audit. Un à la fois pour
/// tout le service : chacun tient un fichier entier en mémoire jusqu'à la fin de son envoi.
pub const AUDIT_EXPORT_MAX_PER_WINDOW: u32 = 10;
pub const AUDIT_EXPORT_WINDOW: Duration = Duration::from_hours(1);
pub const AUDIT_EXPORTS_AT_ONCE: usize = 1;
/// Fichier d'un secret lu au démarrage (`$CREDENTIALS_DIRECTORY/<nom>`).
pub const SECRET_FILE_MAX_BYTES: usize = 4 * KIB;

/// `Authentication-Results` (P1-T3a) : en-têtes examinés au plus pour trouver celui du serveur de confiance ; taille
/// d'une valeur ; résultats (`méthode=résultat`) par en-tête ; commentaires imbriqués. Au-delà : authentification inconnue.
pub const AUTH_RESULTS_MAX_HEADERS: usize = 64;
pub const AUTH_RESULTS_MAX_HEADER_BYTES: usize = 8 * 1024;
pub const AUTH_RESULTS_MAX_RESULTS: usize = 32;
pub const AUTH_RESULTS_MAX_COMMENT_DEPTH: usize = 8;

/// Email analysé (P1-T3b) : destinataires gardés, en-têtes de classification, corps texte (comme
/// `messages.body_text` ; le HTML suit `EMAIL_HTML_MAX_KIB`), sujet et Message-ID (longueur de ligne de la RFC 5322), identifiants `References` gardés.
pub const PARSED_MAX_RECIPIENTS: usize = 100;
pub const PARSED_MAX_CLASSIFICATION_HEADERS: usize = 32;
pub const PARSED_MAX_BODY_CHARS: usize = 200_000;
pub const PARSED_MAX_SUBJECT_CHARS: usize = 998;
pub const PARSED_MAX_MESSAGE_ID_BYTES: usize = 998;
pub const PARSED_MAX_REFERENCES: usize = 100;
/// Adresse brute (longueur de ligne de la RFC 5322) ; nom et type d'une pièce jointe.
pub const PARSED_MAX_FIELD_CHARS: usize = 998;
pub const PARSED_MAX_NAME_CHARS: usize = 255;
/// Boucle (EMAIL §2 étape 5) : au-delà de ce nombre d'emails d'un même expéditeur en une heure, les suivants sont une boucle.
pub const LOOP_MAX_PER_SENDER_PER_HOUR: u32 = 20;
/// Partie `message/delivery-status` ou `text/rfc822-headers` d'un DSN : octets lus au plus (P1-T4b).
pub const DSN_MAX_BYTES: usize = 64 * KIB;
/// Inbox (P1-T8a) : conversations par page.
pub const INBOX_PAGE_MAX: u16 = 50;
/// Inbox (P1-T8d) : caractères au plus de l'aperçu du dernier message d'une conversation.
pub const INBOX_PREVIEW_CHARS: u16 = 140;
/// Inbox (P1-T8d) : un compteur de vue au-delà de ce nombre s'affiche « 999+ ».
pub const INBOX_COUNT_DISPLAY_MAX: u16 = 999;
/// Panneau de détails (P1-T8d, P1-T15) : autres demandes de la même personne affichées (en cours d'abord).
pub const RECENT_REQUESTS_MAX: u8 = 5;
/// Page d'historique d'une adresse (P1-T15b) : demandes par page.
pub const HISTORY_PAGE_MAX: u16 = 25;
/// Page d'une conversation (P1-T8b) : derniers messages affichés.
pub const CONVERSATION_PAGE_MAX_MESSAGES: u16 = 200;
/// Page d'une conversation (P2-T30) : événements montrés dans le fil, les plus récents gardés.
pub const CONVERSATION_PAGE_MAX_EVENTS: u16 = 200;
/// À partir de ce nombre d'événements de suite entre deux messages, ils sont repliés (P2-T30).
pub const CONVERSATION_CHANGES_FOLD: usize = 4;
/// Texte nouveau (P1-T6a) : longueur au plus d'un en-tête de citation (« Le … a écrit : »), sur une ou deux lignes.
pub const QUOTE_HEADER_MAX_CHARS: usize = 300;
/// Bloc d'en-têtes d'Outlook : lignes lues après `De :` pour trouver `Envoyé :`.
pub const QUOTE_OUTLOOK_LOOKAHEAD_LINES: usize = 4;
/// Bloc d'en-têtes d'Outlook : lignes au plus, pour trouver la première ligne du message cité.
pub const QUOTE_OUTLOOK_BLOCK_MAX_LINES: usize = 10;
/// Signature après `-- ` : lignes au plus ; au-delà, la ligne `-- ` est un séparateur et rien n'est coupé.
pub const SIGNATURE_MAX_LINES: usize = 10;
/// Signature mobile (« Envoyé de mon iPhone ») : longueur au plus de la ligne.
pub const MOBILE_SIGNATURE_MAX_CHARS: usize = 80;
/// Modèle d'appareil avec un chiffre (« S23 ») dans une signature mobile : longueur au plus, pour ne jamais prendre un numéro de téléphone.
pub const DEVICE_MODEL_MAX_CHARS: usize = 5;
/// HTML d'un email (P1-T6b) : taille au plus avant nettoyage ; au-delà, seul le texte s'affiche.
pub const EMAIL_HTML_MAX_KIB: usize = 512;
/// HTML d'un email : nombre de `<` au plus (compte bon marché avant l'analyse, qui borne aussi la profondeur).
pub const EMAIL_HTML_MAX_TAGS: usize = 20_000;
/// HTML d'un email (audit du 22 déc. 2026, E2) : mémoire au plus que l'analyse peut prendre en recopiant des balises de
/// mise en forme restées ouvertes (`mail::html_copies` la majore avant l'analyse) ; au-delà, seul le texte s'affiche.
pub const EMAIL_HTML_MAX_COPIED_KIB: usize = 64 * 1024;
/// HTML d'un email : attributs au plus par balise, et éléments ouverts les uns dans les autres au plus. L'analyse prend un
/// temps au carré de l'un et de l'autre.
pub const EMAIL_HTML_MAX_ATTRIBUTES: usize = 256;
pub const EMAIL_HTML_MAX_DEPTH: usize = 3_000;
/// HTML d'emails reçus lu au plus par page d'une demande, pour montrer ceux qui sont mis en page (P1-T23c), les plus récents
/// d'abord ; au-delà, un email plus ancien garde sa version texte.
pub const CONVERSATION_LETTERS_MAX_KIB: usize = 2 * 1024;
/// Nettoyages en même temps au plus : chacun prend du calcul et jusqu'à `EMAIL_HTML_MAX_COPIED_KIB` de mémoire.
pub const EMAIL_HTML_MAX_CLEANINGS: usize = 3;

/// Jeton de réponse (P1-T5c2) : adresses lues au plus, dans l'ordre `Delivered-To`, `To`, `Cc`.
pub const REPLY_TOKEN_MAX_ADDRESSES: usize = 50;

/// Réponse publique saisie par un agent (P1-T9a), en caractères.
pub const REPLY_MAX_CHARS: usize = 20_000;
/// Formulaire de réponse (P1-T9a) : corps du POST au plus. Un caractère pèse au plus 4 octets en UTF-8, chacun encodé
/// en `%XX` (3 octets) ; la marge couvre le nom des champs et la version.
pub const REPLY_FORM_MAX_BYTES: usize = REPLY_MAX_CHARS * 4 * 3 + 4 * KIB;
/// Fichiers joints à une réponse (P1-T7d) : nombre et taille au plus, par fichier et en tout. Encodés en base64 avec la
/// réponse, ils tiennent sous `MAX_RAW_EMAIL_BYTES` (vérifié par `ac_p1_t7_reply_files_fit_in_one_email`).
pub const REPLY_FILES_MAX: usize = 5;
pub const REPLY_FILE_MAX_BYTES: usize = 10 * MIB;
pub const REPLY_FILES_TOTAL_MAX_BYTES: usize = 15 * MIB;
/// Envois de fichiers traités en même temps par le serveur (chacun tient jusqu'à `REPLY_FILE_MAX_BYTES` en mémoire et
/// une connexion à la base) ; au-delà, 429 : la file des autres agents n'attend jamais derrière.
pub const REPLY_FILE_UPLOADS_MAX: usize = 3;
/// Un envoi de fichier figé (connexion perdue) rend sa place après ce délai sans un seul octet reçu (408) ; un envoi lent
/// mais vivant continue, au plus `REPLY_FILE_UPLOAD_MAX` en tout (10 Mio à 12 Kio/s), sinon une place se garde goutte à
/// goutte.
pub const REPLY_FILE_STALL_MAX: Duration = Duration::from_secs(30);
pub const REPLY_FILE_UPLOAD_MAX: Duration = Duration::from_mins(15);
/// En-tête `X-Waqf-File-Name` (nom du fichier en base64) lu au plus, avant tout nettoyage.
pub const REPLY_FILE_NAME_HEADER_MAX_BYTES: usize = KIB;
/// Fichier joint jamais envoyé (P1-T7d2) : effacé, avec son contenu s'il ne sert plus, après ce délai.
pub const REPLY_FILE_DRAFT_RETENTION: Duration = Duration::from_hours(7 * 24);
/// Contenu rangé dont la ligne n'a peut-être pas été écrite (P1-T7d2) : vérifié après ce délai, quand aucun ajout ne
/// peut plus être en cours (un ajout dure au plus le temps d'une requête).
pub const REPLY_FILE_ORPHAN_GRACE: Duration = Duration::from_hours(1);
/// Note interne (P1-T10, SPEC F-COLLAB-2), en caractères.
pub const NOTE_MAX_CHARS: usize = 5_000;
/// Mentions `@nom` d'une note (P1-T10b) : personnes nommées au plus, les premières du texte.
pub const NOTE_MENTIONS_MAX: usize = 10;
/// Formulaire d'une note : le texte encodé (4 octets par caractère, `%XX`) et une marge.
pub const NOTE_FORM_MAX_BYTES: usize = NOTE_MAX_CHARS * 4 * 3 + KIB;
/// Formulaire `application/x-www-form-urlencoded` : champs lus au plus.
pub const FORM_MAX_FIELDS: usize = 8;

/// Réponse sortante (P1-T9b, EMAIL §4.1) : citation du dernier message du client, en caractères.
pub const REPLY_QUOTE_MAX_CHARS: usize = 2_000;
/// `References` d'une réponse : au plus ce nombre d'identifiants, le premier et les derniers.
pub const REPLY_REFERENCES_MAX: usize = 20;
/// Renvois humains d'un même message au résultat inconnu (P1-T9c2) : au plus ce nombre.
pub const REPLY_RESEND_MAX: u32 = 3;

/// Essais d'écriture de « envoyé » après l'accord du serveur de courrier, quand la base est gênée (verrou, délai,
/// redémarrage) : l'écriture est idempotente et le bail de la ligne laisse le temps. Au-delà, résultat inconnu.
pub const SEND_RECORD_ATTEMPTS: u32 = 3;
/// Temps réel (P1-T8c, F-INBOX-3) : changements de demandes en attente par abonné du flux `/events`. Un abonné en retard
/// de plus que cela perd les plus anciens et reçoit « tout relire » (`resync`) : la file ne grandit jamais sans borne.
pub const CHANGES_BUFFER: usize = 256;
/// Flux `/events` ouverts en même temps, pour tout le serveur puis pour un même agent (onglets) ; au-delà, refus (429).
pub const EVENTS_STREAMS_MAX: usize = 200;
pub const EVENTS_STREAMS_PER_AGENT_MAX: usize = 8;
/// Durée d'un flux `/events` : il se ferme ensuite et le navigateur le rouvre seul, avec la session vérifiée de nouveau
/// (une session révoquée ne reçoit donc plus rien après au plus ce délai). Commentaire de maintien toutes les 25 s, sous
/// les délais d'inactivité habituels des relais.
pub const EVENTS_STREAM_MAX_SECS: u64 = 300;
pub const EVENTS_KEEPALIVE_SECS: u64 = 25;
/// Session d'un flux `/events` : relue avant une annonce si la dernière lecture a au moins cet âge (P2-T21b). Une session
/// révoquée ne reçoit donc plus rien au-delà.
pub const EVENTS_SESSION_RECHECK: Duration = Duration::from_secs(30);
/// Attente au hasard, au plus, avant cette lecture : un changement réveille tous les flux au même instant. L'annonce
/// reste sous les 2 s d'AC-INBOX-1.
pub const EVENTS_SESSION_SPREAD: Duration = Duration::from_millis(250);
/// Notifications du navigateur (P2-T12g) : une demande est « nouvelle » pendant ce temps. Un navigateur coupé ou en veille plus
/// longtemps n'annonce donc pas, au retour, tout ce qu'il a manqué. Au plus `ARRIVALS_MAX` numéros par réponse, les plus récents.
pub const ARRIVALS_WINDOW: Duration = Duration::from_mins(10);
pub const ARRIVALS_MAX: u32 = 50;

/// Délai pendant lequel l'agent peut annuler une réponse mise en file (F-MAIL-OUT-4), en secondes ; la ligne d'outbox ne
/// part pas avant. Valeur sans réglage : la configuration (`reply_cancel_secs`) peut le changer (P1-T9c5).
pub const REPLY_CANCEL_WINDOW_SECS: u64 = 10;
/// Délai d'annulation le plus long que la configuration accepte, en secondes.
pub const REPLY_CANCEL_WINDOW_MAX_SECS: u64 = 30;
/// Pastille d'une réponse encore en file (P1-T20h) : la page relit la pastille toutes les `DELIVERY_REFRESH_INTERVAL_SECS`
/// secondes, tant que la réponse a moins de `DELIVERY_REFRESH_WINDOW_SECS` secondes ; après, un rechargement suffit. Deux
/// minutes couvrent le délai d'annulation le plus long (`REPLY_CANCEL_WINDOW_MAX_SECS`), le premier envoi et la première
/// relance (`OUTBOX_BACKOFF_SECS`, 60 s).
pub const DELIVERY_REFRESH_INTERVAL_SECS: u64 = 5;
pub const DELIVERY_REFRESH_WINDOW_SECS: u64 = 120;
/// Formulaire de renvoi : un identifiant de message, rien d'autre.
pub const RESEND_FORM_MAX_BYTES: usize = KIB;
/// Sujet d'origine repris dans `Re: … [WS-n]`, en caractères.
pub const REPLY_SUBJECT_MAX_CHARS: usize = 200;
/// Numéro affiché d'une demande (`WS-1234`) dans un email, en caractères.
pub const REPLY_NUMBER_MAX_CHARS: usize = 20;
/// Aperçu de l'email avant l'envoi (P1-T19c2) : temps laissé à l'iframe pour charger l'aperçu demandé.
pub const PREVIEW_VALIDITY: Duration = Duration::from_secs(60);
/// Aperçus en attente d'affichage, gardés en mémoire au plus ; au-delà, le plus ancien cède sa place.
pub const PREVIEW_PENDING_MAX: usize = 32;
/// Mise en forme d'un texte (P1-T19) : une adresse web plus longue reste du texte, sans lien, en caractères.
pub const RICH_LINK_MAX_CHARS: usize = 2_000;
/// Texte d'un agent (P1-T19c) : un passage en gras plus long reste du texte avec ses étoiles, en caractères.
pub const RICH_BOLD_MAX_CHARS: usize = 200;
/// Texte d'un agent (P1-T19c) : un libellé de lien plus long n'est pas reconnu, en caractères.
pub const RICH_LABEL_MAX_CHARS: usize = 200;
/// Affichage d'un message dans la demande (P1-T19b) : au-delà de ce nombre de lignes ou de caractères, le message est
/// raccourci à l'écran, avec une commande pour afficher la suite.
pub const MESSAGE_FOLD_LINES: usize = 15;
pub const MESSAGE_FOLD_CHARS: usize = 1_200;
/// Envoi SMTP (P1-T9b2) : délai de chaque échange avec le serveur, en secondes.
pub const SMTP_TIMEOUT_SECS: u64 = 30;
/// File d'envoi (P1-T9b2) : délais avant la relance après la 1re, 2e, 3e et 4e tentative échouée, en secondes.
pub const OUTBOX_BACKOFF_SECS: [u64; 4] = [60, 300, 900, 3_600];
/// File d'envoi (audit du 22 déc. 2026, E4, T6) : une réponse dont la boîte est inutilisable (mot de passe ou chiffrement
/// refusé, serveur injoignable) reste en file ce temps au plus depuis son départ prévu, un essai par heure une fois le barème épuisé. Après,
/// elle passe en échec et la demande revient à l'équipe : au-delà d'un jour, mieux vaut qu'un agent le sache.
pub const OUTBOX_HOLD_MAX: Duration = Duration::from_hours(24);
/// File d'envoi : un travailleur qui réserve une ligne la garde ce temps ; passé ce délai, une autre tentative peut la reprendre.
pub const OUTBOX_LEASE_SECS: u64 = 300;
/// Envoi des réponses (P1-T9b3) : lignes de l'outbox traitées au plus par cycle, puis pause.
pub const OUTBOX_BATCH_MAX: u32 = 20;
/// Marche parallèle (P2-T10a) : réponses retenues au plus par réservation du travailleur d'envoi (le reste au passage suivant).
pub const HOLD_BATCH_MAX: u32 = 50;
/// Marche parallèle : réponses en attente qu'un changement de mode retient au plus, en une transaction ; au-delà, refus.
pub const SEND_MODE_HOLD_MAX: u32 = 1000;
/// Envoi des réponses : pause entre deux cycles.
pub const OUTBOX_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Résultat d'envoi inconnu (EMAIL §4.4) : contrôles de « Envoyés » après la fin de la ligne, en secondes (1, 5 et 15 min).
pub const SETTLE_CHECK_DELAYS_SECS: [u64; 3] = [60, 300, 900];
/// Résultat d'envoi inconnu : au-delà de ce délai après la fin de la ligne, on ne cherche plus (un dossier ou un serveur
/// hors service ne retient pas la tâche indéfiniment), en secondes.
pub const SETTLE_GIVE_UP_SECS: u64 = 86_400;
/// Résultat d'envoi inconnu : lignes contrôlées au plus par passage.
pub const SETTLE_BATCH_MAX: u32 = 20;
/// Résultat d'envoi inconnu : pause entre deux passages.
pub const SETTLE_POLL_INTERVAL: Duration = Duration::from_secs(60);
/// Copie dans « Envoyés » (EMAIL §4.4) : attente après l'envoi, pour trouver la copie d'un serveur qui la dépose lui-même.
pub const SENT_COPY_DELAY: Duration = Duration::from_secs(60);
/// Copie dans « Envoyés » : un dépôt qui échoue est repris au barème `OUTBOX_BACKOFF_SECS`, puis à son dernier délai, et
/// abandonné ce temps après l'envoi : une panne de serveur d'un week-end ne perd aucune copie.
pub const SENT_COPY_MAX_AGE: Duration = Duration::from_hours(72);
/// Copie dans « Envoyés » : dépôts au plus par passage (`SETTLE_POLL_INTERVAL`), un seul email en mémoire à la fois.
pub const SENT_COPY_BATCH_MAX: u32 = 10;
/// Copie dans « Envoyés » : durée maximale d'un dépôt entier (email recomposé, connexion, recherche, envoi) ; une minute sous
/// `OUTBOX_LEASE_SECS`, pour noter l'issue avant qu'un autre travailleur puisse reprendre la ligne.
pub const SENT_COPY_SESSION_MAX: Duration = Duration::from_secs(SMTP_SESSION_MAX_SECS);
/// Catalogue de tags (P1-T11b) : longueur d'un slug et d'un libellé (en caractères).
pub const TAG_SLUG_MAX_CHARS: usize = 40;
pub const TAG_LABEL_MAX_CHARS: usize = 60;
/// Catalogue de tags (P1-T11b1b) : nombre de tags au plus, archivés compris.
pub const TAG_CATALOGUE_MAX: usize = 500;
/// Description d'une étiquette (P2-T26a) : en caractères ; la même borne est un `CHECK` de la migration 0114.
pub const TAG_DESCRIPTION_MAX_CHARS: usize = 300;
/// Fusion d'étiquettes (P2-T26a) : demandes touchées au plus par la transaction ; au-delà la fusion est refusée.
pub const TAG_MERGE_MAX_CONVERSATIONS: u32 = 5000;
/// Fusion de deux fiches contact (P1-T16b) : demandes et adresses des deux fiches réunies ; au-delà la fusion est refusée.
pub const CONTACT_MERGE_MAX_CONVERSATIONS: u32 = 1000;
pub const CONTACT_MERGE_MAX_ADDRESSES: usize = 20;
/// Ce que l'agent tape pour désigner l'autre fiche : une adresse (254 octets) ou un numéro.
pub const CONTACT_MERGE_FIELD_MAX_CHARS: usize = 254;
/// Fiche contact (P1-T16d) : notes de l'équipe sur la personne, en caractères ; noms d'avant une correction, gardés pour les masquer
/// avant l'IA, les plus récents.
pub const CONTACT_NOTES_MAX_CHARS: usize = 2_000;
pub const CONTACT_FORMER_NAMES_MAX: usize = 10;
/// Son formulaire : il renvoie aussi les notes réunies par des fusions, plus longues qu'une saisie (6 octets par lettre arabe).
pub const CONTACT_CARD_FORM_MAX_BYTES: usize = 128 * KIB;
/// Propositions d'étiquettes en attente (P2-T26b) : au plus par agent, et en tout.
pub const TAG_PROPOSALS_PER_AGENT: usize = 5;
pub const TAG_PROPOSALS_MAX: usize = 100;
/// Tri d'une conversation (P1-T11a) : agents proposés à l'assignation, au plus.
pub const ASSIGNABLE_AGENTS_MAX: usize = 200;
/// Répartition des nouvelles demandes (P1-T13e) : règles au plus, et destinations d'une règle au plus.
pub const ROUTING_RULES_MAX: usize = 50;
pub const ROUTING_SHARES_MAX: usize = 10;
/// Équipes lues pour les règles, au plus ; autant d'agents par équipe qu'il y en a d'assignables.
pub const TEAMS_MAX: usize = 50;
/// Nom d'une équipe ou d'une règle, et formulaires de la page « Répartition » (un nom et une case par agent assignable).
pub const ROUTING_NAME_MAX_CHARS: usize = 60;
pub const ROUTING_FORM_MAX_BYTES: usize = 16 * KIB;
pub const ROUTING_FORM_MAX_FIELDS: usize = 2 + ASSIGNABLE_AGENTS_MAX;
/// Un email daté de plus longtemps n'est donné à personne (P1-T13d) : c'est une ancienne boîte relevée pour la première
/// fois, pas une demande qui arrive.
pub const ROUTING_MAX_AGE: Duration = Duration::from_hours(7 * 24);
/// « Mettre en pause » (P1-T20b) : la plus longue pause, en heures (90 jours). La forme stockée d'une réponse type tient
/// 7 chiffres de secondes (migrations 0039 et 0042).
pub const PAUSE_MAX_HOURS: u32 = 2_160;
/// Tri d'une conversation : formulaire de deux champs courts (`version`, `value`).
pub const TRIAGE_FORM_MAX_BYTES: usize = KIB;
/// Page `/admin/tags` : formulaire de création (slug ou description, trois libellés de 60 caractères au plus, couleur) ou corps vide.
pub const TAG_FORM_MAX_BYTES: usize = 8 * KIB;
/// Page `/admin/emails` (P1-T2) : emails non traités listés, au plus.
pub const UNPROCESSED_EMAILS_PAGE_MAX: u16 = 200;
/// Tableau d'écarts `/admin/gaps` (P2-T10c) : période montrée.
pub const GAP_BOARD_DAYS: i64 = 14;
/// Tableau d'écarts : lignes montrées au plus par liste (rapports, écarts, réponses retenues).
pub const GAP_BOARD_ROWS: i64 = 200;
/// Page `/admin/team` (« Équipe », P5-T14d2a) : comptes actifs listés, au plus.
pub const TEAM_PAGE_MAX: u16 = 500;
/// Envoi SMTP : durée maximale d'une session entière (connexion, chiffrement, identification, message), en secondes.
pub const SMTP_SESSION_TIMEOUT_SECS: u64 = 120;
/// Envoi SMTP (P1-T7d2) : débit le plus faible admis pour le message ; chaque tranche ajoute une seconde à la session.
pub const SMTP_MIN_BYTES_PER_SEC: usize = 256 * KIB;
/// Envoi SMTP : durée maximale d'une session, message de 25 Mio compris ; une minute sous `OUTBOX_LEASE_SECS`, pour
/// noter l'issue avant qu'un autre travailleur puisse reprendre la ligne.
pub const SMTP_SESSION_MAX_SECS: u64 = 240;

/// Envoi SMTP : attente la plus longue de la réponse à `QUIT`, après la session, une fois l'issue du message connue.
pub const SMTP_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Durée maximale de la session SMTP pour un message de `raw_len` octets, en secondes (P1-T7d2).
/// Base `SMTP_SESSION_TIMEOUT_SECS`, plus une seconde par `SMTP_MIN_BYTES_PER_SEC` octets, bornée à `SMTP_SESSION_MAX_SECS`.
pub fn smtp_session_secs(raw_len: usize) -> u64 {
    let extra = u64::try_from(raw_len / SMTP_MIN_BYTES_PER_SEC).unwrap_or(u64::MAX);
    SMTP_SESSION_TIMEOUT_SECS.saturating_add(extra).min(SMTP_SESSION_MAX_SECS)
}

/// Détection de langue (P1-T13c) : lettres au moins, objet et texte nouveau réunis ; en dessous, langue inconnue.
pub const LANGUAGE_MIN_LETTERS: usize = 20;
/// Détection de langue : caractères lus au plus (objet puis texte nouveau) ; la suite ne compte pas.
pub const LANGUAGE_DETECT_MAX_CHARS: usize = 4_000;
/// Détection de langue : part des lettres arabes hors de l'alphabet arabe (persan, ourdou, sindhi, pachto…) à partir
/// de laquelle le texte n'est pas de l'arabe (un nom propre isolé reste en dessous).
pub const LANGUAGE_NOT_ARABIC_PERCENT: usize = 3;
/// Détection de langue : mots courants différents du persan à partir desquels un texte en lettres arabes n'est pas
/// de l'arabe (le persan s'écrit aussi sans aucune lettre propre).
pub const LANGUAGE_MIN_PERSIAN_WORDS: usize = 2;
/// Détection de langue, écriture latine : mots courants de la langue au moins, répétitions comprises.
pub const LANGUAGE_MIN_COMMON_WORDS: usize = 3;
/// Détection de langue, écriture latine : mots courants différents et « longs » au moins ; les mots d'une ou deux
/// lettres existent dans trop de langues.
pub const LANGUAGE_MIN_LONG_COMMON_WORDS: usize = 2;
/// Détection de langue, écriture latine : lettres au moins d'un mot « long ».
pub const LANGUAGE_LONG_WORD_MIN_CHARS: usize = 3;
/// Détection de langue, écriture latine : part des mots du texte qui sont des mots courants de la langue, au moins.
pub const LANGUAGE_MIN_COMMON_PERCENT: usize = 20;
/// Détection de langue, écriture latine : avance de la première langue sur la deuxième (150 = moitié plus de mots
/// courants) ; en dessous, deux langues voisines ne sont pas départagées.
pub const LANGUAGE_LEAD_PERCENT: usize = 150;
/// Historique d'une adresse (P1-T15) : deux demandes de la même adresse reçues à moins de ce délai l'une de l'autre
/// sont signalées comme doublon possible.
pub const DUPLICATE_WINDOW: Duration = Duration::from_hours(24);

/// Bibliothèque de réponses (P1-T12, BOT §4) : texte commun d'une réponse (macro et bot), en caractères au plus.
pub const RESPONSE_TEXT_MAX_CHARS: usize = 1_200;
/// Bibliothèque de réponses : texte d'email d'une réponse (variables, formule de politesse), en caractères au plus.
pub const RESPONSE_EMAIL_TEXT_MAX_CHARS: usize = 5_000;
/// Bibliothèque de réponses : liens du texte commun (macro et bot), au plus. La base la répète (migration 0150).
pub const RESPONSE_LINKS_MAX: usize = 10;
/// Bibliothèque de réponses : liens du texte d'email, au plus. La base la répète (migration 0150).
pub const RESPONSE_EMAIL_LINKS_MAX: usize = 3;
/// Bibliothèque de réponses : signes diacritiques à la suite sur une même lettre, au plus.
pub const RESPONSE_MARKS_MAX: usize = 4;
/// Bibliothèque de réponses : chiffres à la suite (séparateurs retirés) admis ; un de plus ressemble à un numéro.
pub const RESPONSE_DIGITS_MAX: usize = 6;
/// Bibliothèque de réponses : entrées de la liste des liens autorisés, au plus.
pub const RESPONSE_ALLOWED_LINKS_MAX: usize = 50;
/// Formulaire des liens permis (P2-T37c) : autant que l'adresse de la page de confirmation peut en porter.
pub const LINKS_FORM_MAX_BYTES: usize = 64 * KIB;
/// Champs lus dans le formulaire d'une boîte mail (P2-T38c) : il en a quinze.
pub const MAILBOX_FORM_FIELDS_MAX: usize = 20;
/// Essai d'une boîte (P2-T38b) : réception et envoi ensemble, connexions et mots de passe compris.
pub const MAILBOX_TEST_TIMEOUT: Duration = Duration::from_secs(45);
/// Essais de boîtes en même temps ; au-delà, la page demande de recommencer.
pub const MAILBOX_TESTS_MAX: usize = 1;
/// Essais d'une même boîte par `MAILBOX_TEST_WINDOW` : un hébergeur bloque un compte après trop de mots de passe refusés.
pub const MAILBOX_TESTS_PER_WINDOW: u32 = 5;
pub const MAILBOX_TEST_WINDOW: Duration = Duration::from_mins(15);
/// Dossiers d'une boîte montrés après un essai.
pub const MAILBOX_FOLDERS_MAX: usize = 100;
/// Taille de ce formulaire : ses champs font au plus 255 caractères.
pub const MAILBOX_FORM_MAX_BYTES: usize = 8 * KIB;
/// Longueur d'une valeur insérée dans une réponse (prénom, numéro de demande), en caractères, après nettoyage.
pub const RESPONSE_VALUE_MAX_CHARS: usize = 60;
/// Bibliothèque de réponses : titre d'une réponse, en caractères au plus.
pub const RESPONSE_TITLE_MAX_CHARS: usize = 80;
/// Bibliothèque de réponses : paragraphes (passages, séparés par une ligne vide) d'un texte, au plus (ADR 0022). Un texte
/// enregistré avant cette borne se relit ; au-delà, le reste compte comme un seul dernier passage.
pub const RESPONSE_PASSAGES_MAX: usize = 20;
/// Bibliothèque de réponses : langues d'une réponse, au plus.
pub const RESPONSE_LANGUAGES_MAX: usize = 30;
/// Révisions relues par langue, de la plus récente à la plus ancienne, pour retrouver le texte que montre le bot en ligne
/// (F-MACRO-4) ; au-delà, la macro prend le dernier texte.
pub const RESPONSE_ONLINE_LOOKBACK_MAX: u16 = 200;
/// Actions d'une macro (P1-T12e) : étiquettes posées à l'envoi, au plus. Recopiée dans le CHECK de la migration 0039 ;
/// ne la baisser (comme `PAUSE_MAX_HOURS`) qu'avec une migration qui réécrit les actions stockées (DECISIONS).
pub const RESPONSE_ACTION_TAGS_MAX: usize = 5;
/// Insertions de réponses notées par demande (P2-T6c) : au-delà, plus rien n'est noté, le journal reste borné (deux
/// envois simultanés peuvent la dépasser de peu).
pub const RESPONSE_INSERTS_PER_CONVERSATION_MAX: u16 = 100;
/// Corps de `POST /c/{number}/responses/{id}/inserted` : un code de langue.
pub const RESPONSE_INSERTED_FORM_MAX_BYTES: usize = KIB;
/// Formulaire de réponse (P1-T12e2) : `version`, `body`, `confirm`, puis les actions d'une macro (étiquettes,
/// assignation, statut) et les fichiers joints vus (`file`, P1-T7d2) ; au-delà, refusé.
pub const REPLY_FORM_MAX_FIELDS: usize = 3 + RESPONSE_ACTION_TAGS_MAX + 2 + REPLY_FILES_MAX;
/// Écran « Réponses » : lignes montrées au plus (au-delà, la liste le dit ; la recherche viendra avec la palette).
pub const RESPONSE_LIST_MAX: usize = 500;
/// Formulaire d'une réponse : titre, texte et texte d'email encodés (un caractère peut prendre 12 octets).
pub const RESPONSE_FORM_MAX_BYTES: usize = 96 * KIB;

/// Jetons comptés par un serveur d'IA pour un appel, au plus tant de fois la réserve (un jeton pour 3 octets) : au-delà, son compte est faux.
pub const AI_USAGE_MAX_TIMES: u32 = 4;

/// IA (P6-T1, AI §5) : chiffres (séparés au plus par de petits trous) à partir desquels un nombre est masqué avant
/// l'envoi au modèle (téléphone, IBAN, carte) ; en dessous, une version ou un petit code reste lisible.
pub const AI_REDACT_MIN_DIGITS: usize = 7;
/// IA : texte d'un contact masqué en une fois, en caractères au plus (le masquage refuse au-delà, sans rien parcourir).
/// Valeur du profil local (`ai::profile`), comme la sortie, la requête, le contexte et la question plus bas.
pub const AI_REDACT_MAX_CHARS: usize = 8_000;
/// IA : valeurs du contact déjà connues (nom, adresse) cherchées dans son texte, au plus.
pub const AI_REDACT_KNOWN_MAX: usize = 20;
/// IA (ADR 0025 §3) : messages d'une conversation masqués ensemble, au plus (`AI_REDACT_MAX_CHARS` caractères en tout).
pub const AI_REDACT_MESSAGES_MAX: usize = 100;
/// IA : noms annoncés dans une conversation puis cherchés partout ailleurs, au plus ; les suivants ne sont masqués que là
/// où ils sont annoncés.
pub const AI_REDACT_LEARNED_MAX: usize = 50;
/// IA (P6-T9e) : places que le second filet peut donner en une lecture d'une conversation, au plus ; au-delà, sa réponse est
/// invalide et rien ne part.
pub const AI_DETECTIONS_MAX: usize = 200;
/// IA : longueur d'une donnée trouvée par le second filet, en caractères, au plus (une adresse complète tient largement).
pub const AI_DETECTION_MAX_CHARS: usize = 200;
/// IA : délai du second filet pour une conversation entière, relecture comprise.
pub const AI_DETECTOR_TIMEOUT: Duration = Duration::from_secs(30);
/// IA (AI §8) : jetons de sortie d'un appel au modèle, raisonnement compris, au plus (le banc d'essai de Gemma 4 E4B
/// avec raisonnement tenait en 2 500).
pub const AI_OUTPUT_TOKENS_MAX: u32 = 3_000;
/// IA : consignes (gabarit et sources) et données d'une requête au modèle, en caractères au plus.
pub const AI_REQUEST_MAX_CHARS: usize = 54_000;
/// IA : contexte du modèle (ADR 0029 : 24 k jetons, pour un sommaire d'environ 250 fiches) : consignes, données et sortie
/// ensemble, vérifié à chaque requête.
pub const AI_CONTEXT_TOKENS: u32 = 24_000;
/// IA : octets de texte comptés pour un jeton, estimation prudente (3 lettres latines, une lettre arabe et demie). Mesuré
/// avec le découpage de Gemma 4 : 3,7 à 5,1 pour nos textes, 1 pour une suite de chiffres.
pub const AI_BYTES_PER_TOKEN: usize = 3;
/// IA : poids d'un jeton dans l'estimation prudente de `ai::context` (une lettre latine pèse 1, une lettre arabe 2, un
/// chiffre ou un signe 3, et jamais moins que ses octets). Une requête qui pèse `AI_REQUEST_MAX_CHARS` au plus tient donc
/// aussi dans cette borne en caractères.
pub const AI_TOKEN_WEIGHT: usize = 3;
// Requête et réponse au plus, et 3 000 jetons de marge (gabarit de discussion du serveur, écart de l'estimation) ; et une
// requête assemblée, dont le poids majore les octets, passe toujours la vérification de `ai::llm::ChatRequest::new`.
const _: () = assert!(
    AI_REQUEST_MAX_CHARS / AI_TOKEN_WEIGHT + AI_OUTPUT_TOKENS_MAX as usize + 3_000 <= AI_CONTEXT_TOKENS as usize
);
const _: () = assert!(AI_REQUEST_MAX_CHARS <= (AI_CONTEXT_TOKENS - AI_OUTPUT_TOKENS_MAX) as usize * AI_BYTES_PER_TOKEN);
/// IA : question du contact, masquée, en octets UTF-8 au plus ; la suite est coupée et signalée. Un découpeur en jetons
/// rend au plus un jeton par octet : c'est un vrai majorant, même pour un texte hostile (2 000 jetons).
pub const AI_QUESTION_MAX_BYTES: usize = 2_000;
const _: () = assert!(AI_QUESTION_MAX_BYTES <= AI_REDACT_MAX_CHARS);
/// Objet d'un email lu par l'IA avant le message (P6-T10f) ; plus long, une personne répond.
pub const AI_SUBJECT_MAX_CHARS: usize = 200;
/// IA : fin de texte jetée quand la question dépasse `AI_REDACT_MAX_CHARS`, en caractères : une donnée coupée là n'est
/// plus reconnue par le masquage. La plus longue est un IBAN : 34 signes et, entre deux, trois signes et une fin de ligne
/// (`AI_REDACT_REACH` par signe, 170). Une adresse anglaise coupée avant « Street » ou une ville avant son code postal
/// (trois mots) est plus courte. Une valeur connue du contact plus longue élargit cette marge d'autant.
pub const AI_QUESTION_UNSURE_TAIL_CHARS: usize = 200;
/// IA : étendue dans un texte d'un signe d'une donnée à masquer, au plus : lui, trois signes et une fin de ligne.
pub const AI_REDACT_REACH: usize = 5;
const _: () = assert!(34 * AI_REDACT_REACH <= AI_QUESTION_UNSURE_TAIL_CHARS);
/// IA (AI §3) : sources données au modèle, au plus (Hit@5).
pub const AI_SOURCES_MAX: usize = 5;
/// IA (ADR 0029) : fiches que le modèle choisit dans le sommaire, au plus.
pub const AI_CHOICE_MAX: usize = 5;
/// IA : fiches choisies données en entier à la rédaction, au plus ; les suivantes remplacent une fiche retirée entre-temps.
pub const AI_DRAFT_SOURCES_MAX: usize = 3;
/// IA : jetons de sortie du choix des fiches, au plus (cinq numéros en JSON).
pub const AI_CHOICE_OUTPUT_TOKENS: u32 = 60;
/// IA : jetons de sortie du second avis, au plus (deux mots de nos listes, en JSON).
pub const AI_OPINION_OUTPUT_TOKENS: u32 = 40;
/// IA : début du texte d'une fiche écrit dans sa ligne du sommaire, en caractères au plus.
pub const AI_SUMMARY_EXCERPT_CHARS: usize = 80;
/// IA : ligne d'une fiche trop courte pour dire son sujet (« Bonjour, ») : la suivante sert d'extrait.
pub const AI_SUMMARY_LINE_MIN_CHARS: usize = 25;
/// IA : mots de suite communs à nos consignes et à un brouillon qui font une consigne recopiée.
pub const AI_RULES_ECHO_WORDS: usize = 8;
/// IA (P6-T5b2) : passages demandés et pas finis, toutes demandes confondues, au plus. Un seul est fait à la fois.
pub const AI_RUNS_OPEN_MAX: i64 = 20;
/// IA (P6-T5b2c) : mots de suite d'une réponse envoyée repris d'un brouillon qui font dire qu'elle en vient.
pub const AI_BORROWED_WORDS: usize = 8;
/// IA : derniers brouillons d'une demande comparés à une réponse envoyée, au plus.
pub const AI_BORROWED_DRAFTS_MAX: i64 = 10;
/// IA : un passage pas fini depuis ce délai est oublié (IA éteinte entre-temps).
pub const AI_RUN_OPEN_MAX_AGE: Duration = Duration::from_hours(24);
/// IA : pause entre deux regards sur les brouillons demandés.
pub const AI_DRAFT_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Durée au plus d'un passage : six appels au plus long (`AI_CALL_TIMEOUT_MAX`), fiche impossible comprise, et une marge. Au-delà, il est bloqué.
pub const AI_DRAFT_PASS_MAX: Duration = Duration::from_mins(65);
/// IA : trace d'un passage (coût, issue, fiches citées), gardée 12 mois ; son texte, comme un brouillon (`DRAFT_KEEP`).
pub const AI_RUN_KEEP: Duration = Duration::from_hours(365 * 24);
/// Bac à sable de l'IA (P6-T7) : question tapée, en caractères au plus.
pub const AI_SANDBOX_QUESTION_MAX_CHARS: usize = 2_000;
/// Formulaire du bac à sable : la question, encodée au pire (12 octets par caractère), et la langue.
pub const AI_SANDBOX_FORM_MAX_BYTES: usize = 32 * KIB;
/// Un essai et ses textes sont oubliés après ce délai ; plus d'un jour, car sa dépense compte dans le budget du jour.
pub const AI_SANDBOX_KEEP: Duration = Duration::from_hours(48);
const _: () = assert!(AI_SANDBOX_KEEP.as_secs() > 24 * 3_600);
/// Réponse refusée du modèle gardée avec un essai, en caractères au plus.
pub const AI_SANDBOX_RAW_MAX_CHARS: usize = 8_000;
/// Secondes entre deux regards de la page sur un essai en cours.
pub const AI_SANDBOX_REFRESH_SECS: u64 = 5;
/// Sujets réservés par l'organisation (P6-T10) : au plus, et mots par sujet.
pub const AI_TOPICS_MAX: usize = 20;
pub const AI_TOPIC_WORDS_MAX: usize = 20;
pub const AI_TOPIC_NAME_MAX_CHARS: usize = 60;
pub const AI_TOPIC_WORD_MAX_CHARS: usize = 40;
/// Un mot plus court se trouverait dans presque toutes les demandes.
pub const AI_TOPIC_WORD_MIN_LETTERS: usize = 3;
/// Gardes de l'IA : au-delà, aucune fin arabe n'est cherchée. Le plus long mot d'un sujet, en lettres de deux octets, et ses particules.
pub const AI_GUARD_WORD_MAX_BYTES: usize = 2 * AI_TOPIC_WORD_MAX_CHARS + 20;
/// La liste entière, telle que tapée.
pub const AI_TOPICS_FORM_MAX_BYTES: usize = 256 * KIB;
/// IA : une traduction a au plus `AI_TRANSLATION_GROWTH` fois les caractères de l'original, plus `AI_TRANSLATION_SPARE_CHARS` : au-delà,
/// le modèle a ajouté du texte (P6-T3).
pub const AI_TRANSLATION_GROWTH: usize = 3;
pub const AI_TRANSLATION_SPARE_CHARS: usize = 100;
/// IA : un résumé se propose à partir de ce nombre de messages échangés, et lit les derniers, au plus (P6-T3c).
pub const AI_RECAP_MIN_MESSAGES: i64 = 4;
pub const AI_RECAP_MESSAGES_MAX: i64 = 40;
/// Début lu de chaque message, en caractères, et tout l'échange lu une fois masqué, en octets.
pub const AI_RECAP_MESSAGE_MAX_CHARS: i32 = 2_000;
pub const AI_RECAP_MAX_BYTES: usize = 12_000;
/// Le résumé : ce que le modèle peut écrire, et ce qui est admis.
pub const AI_RECAP_OUTPUT_TOKENS: u32 = 600;
pub const AI_RECAP_MAX_CHARS: usize = 2_000;
/// Et la traduction d'une réponse en a au moins un sur `AI_TRANSLATION_SHRINK` (le chinois en demande bien moins que le français).
pub const AI_TRANSLATION_SHRINK: usize = 6;
/// IA : réponses comparées à une question, et fiches lues pour le sommaire, au plus, les plus récemment vérifiées d'abord.
pub const AI_SOURCES_SCANNED_MAX: usize = 500;
/// IA (ADR 0025) : article donné en une seule fiche jusqu'à cette taille, en caractères ; au-delà, une fiche par section.
/// Trois fiches de cette taille en français tiennent d'ordinaire dans le profil local ; pas toujours si le sommaire est plein.
pub const AI_ARTICLE_WHOLE_MAX_CHARS: usize = 3_000;
/// IA : une section avec ses introductions et les encadrés de l'article, en caractères au plus ; plus longue, elle n'est
/// pas une source, et l'équipe le sait. Une section arabe de cette taille peut encore ne pas tenir à côté d'un sommaire plein.
pub const AI_SECTION_MAX_CHARS: usize = 6_000;
/// IA : titres qui mènent à une section, réunis, en caractères au plus : ils sont écrits en entier au sommaire.
pub const AI_SECTION_HEADING_MAX_CHARS: usize = 200;
/// IA : morceaux d'un article (son introduction, puis un par titre), au plus ; au-delà, l'article n'est pas une source.
pub const AI_ARTICLE_SECTIONS_MAX: usize = 50;
/// IA : part de la question (en rareté des mots) qu'une réponse doit contenir pour être une source, en pour cent ; en
/// dessous, l'IA s'abstient.
pub const AI_SOURCE_MIN_SHARE_PERCENT: u32 = 30;
/// IA : mots distincts en commun à partir desquels une part plus petite suffit (question longue).
pub const AI_SOURCE_WORDS_ENOUGH: u32 = 3;
/// IA : cette part plus petite, en pour cent : trois mots banals dans une longue question ne font pas une source.
pub const AI_SOURCE_WORDS_MIN_SHARE_PERCENT: u32 = 15;
/// IA : mots utiles d'une question cherchés dans les sources, au plus, dans leur ordre d'arrivée.
pub const AI_QUESTION_WORDS_MAX: usize = 24;
/// IA : longueur minimale d'un mot cherché, en caractères (plus court, il est dans presque tous les textes).
pub const AI_QUESTION_WORD_MIN_CHARS: usize = 3;
// Bot à boutons (P5-T1a, BOT §4) : règles « bien formé », refusées à l'enregistrement quel que soit le chemin. Elles
// ne sont pas réglables : la preuve K10 les suppose.
/// Thèmes de l'accueil, au plus (boutons fixes non comptés).
pub const BOT_THEMES_MAX: usize = 9;
/// Sujets d'un thème, au plus (boutons fixes non comptés).
pub const BOT_TOPICS_PER_THEME_MAX: usize = 9;
/// Lignes du plan (accueil, thèmes, sujets), au plus : 91 possibles avec les deux limites ci-dessus.
pub const BOT_LINES_MAX: usize = 100;
/// Texte d'un bouton (thème ou sujet), en caractères au plus.
pub const BOT_LABEL_MAX_CHARS: usize = 60;
/// Message de l'accueil ou d'un thème, en caractères au plus.
pub const BOT_MESSAGE_MAX_CHARS: usize = 300;
/// Texte d'une réponse pour le bot : celui de la bibliothèque de réponses, en caractères au plus.
pub const BOT_ANSWER_MAX_CHARS: usize = RESPONSE_TEXT_MAX_CHARS;
/// Liens d'une réponse pour le bot : ceux d'un texte de la bibliothèque, au plus.
pub const BOT_ANSWER_LINKS_MAX: usize = RESPONSE_LINKS_MAX;
/// Langues d'un texte du bot, au plus : autant que pour une réponse de la bibliothèque.
pub const BOT_LANGUAGES_MAX: usize = RESPONSE_LANGUAGES_MAX;

// Règles « prêt » et conseils (P5-T1b, BOT §4) : vérifiés à la mise en ligne seulement.
/// Sujets d'un thème, au moins, pour la mise en ligne.
pub const BOT_TOPICS_PER_THEME_MIN: usize = 2;
/// Sujets d'un thème au-delà desquels la vérification conseille de regrouper.
pub const BOT_TOPICS_PER_THEME_ADVICE: usize = 7;
/// Une réponse prend pour titre le bouton qui y mène, à partir de ce nombre de caractères : « Non » ne dit rien sans sa question.
pub const BOT_ANSWER_TITLE_MIN_CHARS: usize = 4;
/// Texte d'un bouton au-delà duquel la vérification conseille de raccourcir.
pub const BOT_LABEL_ADVICE_CHARS: usize = 40;
/// Texte d'une réponse au-delà duquel la vérification conseille de raccourcir.
pub const BOT_ANSWER_ADVICE_CHARS: usize = 600;
/// Gestes du bot dont le plan d'avant est gardé pour l'annulation (BOT §5) ; l'auteur de chaque geste est toujours gardé.
pub const BOT_UNDO_MAX: usize = 50;
/// Gestes gardés entre deux mises en ligne (BOT §5) : au-delà, le geste est refusé (pas de journal sans borne).
pub const BOT_DRAFT_OPS_MAX: usize = 5_000;
/// Mises en ligne et corrections seules d'un compte sur 24 heures écoulées (BOT §6) ; revenir à la version d'avant et retirer un sujet n'y comptent pas.
pub const BOT_PUBLISH_PER_DAY_MAX: usize = 20;
/// Retours à la version d'avant d'un compte sur 24 heures écoulées : hors du quota des mises en ligne, mais bornés
/// (chaque retour écrit une version entière et alerte chaque administrateur).
pub const BOT_ROLLBACK_PER_DAY_MAX: usize = 10;
/// Sujets retirés par un compte sur 24 heures écoulées : hors du quota des mises en ligne, mais bornés pour la même raison.
pub const BOT_WITHDRAW_PER_DAY_MAX: usize = 20;
/// Délai de sécurité du bot (G6, AC-BOT-7), éteint tant qu'un propriétaire ne l'a pas coché (P5-T17b) : durée proposée à
/// l'écran et bornes. Coché, aucun geste du bot à clé d'accès pendant cette durée après la création du compte, une clé
/// ajoutée, un code de secours utilisé, un rôle changé ou un droit en plus coché ; un assouplissement attend autant.
pub const BOT_KEY_LOCKOUT_HOURS: u32 = 24;
pub const BOT_KEY_LOCKOUT_MIN_HOURS: u32 = 1;
pub const BOT_KEY_LOCKOUT_MAX_HOURS: u32 = 168;
/// Durée d'un accord donné par une deuxième personne à un contenu du bot (V1) : au plus une semaine.
pub const BOT_APPROVAL_VALIDITY: Duration = Duration::from_hours(168);
/// Un compte arrête le bot sans clé d'accès une fois sur cette durée ; ensuite il la présente (V4).
pub const BOT_STOP_WITHOUT_KEY_EVERY: Duration = Duration::from_hours(24);
/// Essais d'une écriture de version du bot quand une autre transaction a allongé la chaîne d'audit entre-temps.
pub const BOT_VERSION_WRITE_TRIES_MAX: usize = 3;
/// Versions montrées par page de l'historique du bot (P5-T5c).
pub const BOT_HISTORY_PAGE: usize = 50;
/// Corps d'un arrêt ou d'une relance du bot (P5-T5c) : un motif et une empreinte.
pub const BOT_GESTURE_MAX_BYTES: usize = KIB;
/// Exports du bot préparés ou en téléchargement en même temps (P5-T3g) : chacun tient en mémoire, `BOT_FILE_MAX_BYTES` au plus.
pub const BOT_EXPORTS_AT_ONCE: usize = 2;
/// Demande de mise en ligne du bot : une note de 300 caractères, des empreintes, des codes de langue.
pub const BOT_PUBLISH_MAX_BYTES: usize = 4 * KIB;
/// Une modification du bot (P5-T7) : le texte d'avant et celui d'après ; assez large pour dire « trop long » à un texte collé.
pub const BOT_EDIT_MAX_BYTES: usize = 64 * KIB;
/// Un parcours du bot, son nom et son déclencheur (P5-T12a) : dix débuts de chemin encodés y tiennent largement.
pub const BOT_FLOW_FORM_MAX_BYTES: usize = 16 * KIB;
/// Aperçus du bot préparés en même temps (P5-T5b) ; au-delà, le cadre demande de recommencer.
pub const BOT_PREVIEWS_MAX: usize = 4;
/// Images écrites dans un aperçu du bot, chaque apparition comptée ; au-delà, leur description.
pub const BOT_PREVIEW_IMAGES_MAX_BYTES: i64 = 8 * 1_024 * 1_024;
/// Textes de réponse lus pour une relecture du bot : un par sujet et par langue servie, au plus.
pub const BOT_CITED_TEXTS_MAX: usize = BOT_BLOCKS_MAX * BOT_LANGUAGES_MAX;
/// Fichier d'échange du bot (BOT §8), au plus ; au-delà, refusé en bloc avant lecture.
pub const BOT_FILE_MAX_BYTES: usize = 4 * MIB;
/// Plus grand prochain numéro de bloc ou de parcours qu'un fichier importé peut imposer : les compteurs ne reculent jamais.
pub const BOT_FILE_ID_MAX: u32 = 1_000_000;
// Graphe du bot (P5-T1e, ADR 0019, BOT §16) : règles « bien formé », non réglables (la preuve K10 les suppose) :
// parcours et sous-parcours d'un bot, blocs d'un parcours, blocs du bot, écrans puis blocs d'une marche du Début à une fin
// (sous-parcours dépliés, W7, ADR 0027 §10), sorties d'un bloc Boutons, sorties nommées d'un sous-parcours, préfixes de chemin d'un
// déclencheur et longueur de chacun en caractères.
pub const BOT_FLOWS_MAX: usize = 20;
pub const BOT_FLOW_BLOCKS_MAX: usize = 150;
/// Plus grand écart d'un bloc déplacé à la main avec sa place calculée, en pixels ; répété par la migration 0149.
pub const BOT_LAYOUT_OFFSET_MAX: u32 = 20_000;
/// Note de l'équipe sur un bloc, en caractères ; répété par la migration 0196.
pub const BOT_NOTE_MAX_CHARS: usize = 500;
pub const BOT_BLOCKS_MAX: usize = 600;
pub const BOT_PATH_SCREENS_MAX: usize = 12;
pub const BOT_PATH_BLOCKS_MAX: usize = 40;
/// Questions au visiteur sur un chemin, sous-parcours dépliés (BOT §17).
pub const BOT_PATH_QUESTIONS_MAX: usize = 5;
/// Sorties prises jusqu'au formulaire, jointes à la demande : une par écran, plus celle de l'écran « C'est réglé ».
pub const BOT_PATH_TAPS_MAX: usize = BOT_PATH_SCREENS_MAX + 1;
/// Nom d'une réponse du visiteur, vu de l'équipe, en caractères.
pub const BOT_ANSWER_NAME_MAX_CHARS: usize = 30;
/// Réponse du visiteur, en caractères au plus : texte court, texte long, nombre ou identifiant (en chiffres).
pub const BOT_SHORT_ANSWER_MAX_CHARS: usize = 120;
pub const BOT_LONG_ANSWER_MAX_CHARS: usize = 1_000;
pub const BOT_DIGITS_ANSWER_MAX_CHARS: usize = 10;
/// Listes sans demande (P5-T16) : en service au plus, archivées comprises au plus, et nom en caractères.
pub const BOT_LISTS_MAX: usize = 20;
pub const BOT_LISTS_TOTAL_MAX: usize = 200;
pub const BOT_LIST_NAME_MAX_CHARS: usize = 60;
/// Entrées d'une page de l'écran « Listes ».
pub const BOT_LIST_PAGE: usize = 50;
/// Entrées d'un export CSV des listes ; au-delà, l'écran demande de choisir une liste ou un état.
pub const BOT_LIST_EXPORT_MAX: usize = 10_000;
/// Ses textes en tout, et les entrées lues à la fois : le fichier est fait en mémoire, un seul à la fois.
pub const BOT_LIST_EXPORT_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const BOT_LIST_EXPORT_BATCH: usize = 500;
pub const BOT_LIST_EXPORTS_AT_ONCE: usize = 1;
/// Entrées d'une liste : bien au-delà d'un usage normal, pour qu'un robot patient ne remplisse pas le disque. Pleine, elle refuse.
pub const BOT_LIST_ENTRIES_MAX: usize = 50_000;
/// À partir d'ici, l'écran « Listes » prévient l'équipe : 90 %, le temps de supprimer ou de changer de liste.
pub const BOT_LIST_NEARLY_FULL: usize = 45_000;
/// Signalements d'un texte du bot (P5-T5d) : commentaire en caractères, ouverts au plus dans toute l'équipe et par personne (une seule
/// ne peut pas fermer la porte aux autres), et corps du formulaire.
pub const BOT_REPORT_COMMENT_MAX_CHARS: usize = 500;
pub const BOT_REPORTS_OPEN_MAX: usize = 200;
pub const BOT_REPORTS_OPEN_PER_AUTHOR: usize = 50;
pub const BOT_REPORT_FORM_MAX_BYTES: usize = 8 * KIB;
/// La suite donnée est montrée à l'auteur pendant ce temps ; un signalement traité est gardé au moins autant (`KEPT_MIN_DAYS`).
pub const BOT_REPORT_ANSWER_SHOWN: Duration = Duration::from_hours(30 * 24);
/// Retards auxquels la revue du bot est rappelée (P5-T8b3b), et délai où une deuxième « revue faite » ne compte pas.
pub const BOT_REVIEW_REMINDERS: [Duration; 2] = [Duration::from_hours(7 * 24), Duration::from_hours(14 * 24)];
pub const BOT_REVIEW_ONCE: Duration = Duration::from_hours(1);
/// Chiffres du bot (P5-T8a, BOT §11) : événements d'un envoi, son corps, envois par IP et par réseau par `WIDGET_RATE_WINDOW` (une
/// visite en fait un à trois ; une mosquée ou un opérateur mobile partage une adresse).
pub const BOT_EVENTS_MAX: usize = 20;
pub const BOT_EVENTS_MAX_BYTES: usize = 4 * KIB;
pub const BOT_EVENTS_PER_IP: u32 = 60;
pub const BOT_EVENTS_PER_NETWORK: u32 = 600;
/// Un même compteur s'arrête là chaque jour : atteint, il est douteux (un robot, sans doute).
pub const BOT_COUNT_DAY_MAX: i32 = 5_000;
/// Compteurs gardés 25 mois au plus (CNIL, mesure d'audience) : les 25 mois les plus courts, moins le jour en cours.
pub const BOT_COUNT_KEEP: Duration = Duration::from_hours(757 * 24);
/// Versions dont la mémoire garde ce que chaque bloc peut compter (quelques dizaines de Kio chacune) : plus que n'en remplacent 24 h.
pub const BOT_COUNTED_VERSIONS_MAX: usize = 64;
/// Envois comptés à la fois : ils touchent les mêmes lignes, et ne prennent qu'une des places publiques de la base.
pub const BOT_COUNTS_AT_ONCE: usize = 1;
/// « À regarder » (P5-T8b) : blocs montrés au plus, et part des visites perdues qui les y met, en pour cent.
pub const BOT_WATCH_MAX: usize = 5;
/// Les chiffres sur le dessin et dans la liste des parcours (P5-T8b5) : au-delà, la page se montre sans eux.
pub const BOT_FIGURES_WAIT: Duration = Duration::from_secs(2);
pub const BOT_WATCH_PERCENT_MIN: u64 = 20;
/// Sujets que le bot ne couvre pas (P6-T8) : endroits montrés au plus, et dernières demandes citées pour chacun.
pub const BOT_GAPS_MAX: usize = 20;
pub const BOT_GAP_REQUESTS_MAX: u8 = 3;
/// Suites d'un écran tracées dans le schéma des chiffres du bot, les plus visitées d'abord ; celles du premier écran le sont toutes.
pub const BOT_FIGURES_NEXT_MAX: usize = 3;
/// Versions relues, les plus récentes, pour savoir lesquelles numérotent leurs blocs comme celle en ligne.
pub const BOT_FIGURES_VERSIONS_MAX: i64 = 1_000;
pub const BOT_BUTTONS_MIN: usize = 2;
pub const BOT_BUTTONS_MAX: usize = 9;
pub const BOT_SUB_EXITS_MAX: usize = 9;
pub const BOT_TRIGGER_PATHS_MAX: usize = 10;
pub const BOT_TRIGGER_PATH_MAX_CHARS: usize = 200;
/// Adresse de la page visitée, en octets au plus (un titre arabe encodé prend 6 octets par lettre) ; au-delà, inconnue.
pub const BOT_VISIT_PAGE_MAX_BYTES: usize = 8 * KIB;
/// Code d'une demande d'identifiant des fichiers au format 2, lus seulement.
pub const BOT_PROMPT_CODE_MAX_CHARS: usize = 32;
/// Conseils du graphe (« prêt » ne bloque pas) : marche longue en écrans, parcours chargé en blocs.
pub const BOT_PATH_SCREENS_ADVICE: usize = 6;
pub const BOT_FLOW_BLOCKS_ADVICE: usize = 80;
/// Lignes de la table d'écrans du graphe, tous parcours compris (un sous-parcours compte une fois par appel).
pub const BOT_TABLE_ROWS_MAX: usize = 20_000;
/// Table d'écrans d'une langue, en octets au plus (BOT §4) : ce que le visiteur reçoit en une fois.
pub const BOT_TABLE_MAX_BYTES: usize = 256 * KIB;
// L'accueil, plus chaque thème et ses sujets, tient dans `BOT_LINES_MAX`.
const _: () = assert!(BOT_THEMES_MAX * (1 + BOT_TOPICS_PER_THEME_MAX) < BOT_LINES_MAX);
/// IA (ADR 0025 §1) : plafonds d'un profil de modèle, quel que soit le modèle. Contexte en jetons.
pub const AI_CONTEXT_TOKENS_CEILING: u32 = 200_000;
/// IA : liens d'un brouillon, au plus : moins qu'un texte écrit par l'équipe.
pub const AI_DRAFT_LINKS_MAX: usize = 3;
/// IA : sortie d'un appel, en jetons, au plus (tient largement sous `AI_REPLY_MAX_BYTES`).
pub const AI_OUTPUT_TOKENS_CEILING: u32 = 16_000;
const _: () = assert!(AI_OUTPUT_TOKENS_CEILING as usize * 8 <= AI_REPLY_MAX_BYTES);
/// IA : texte masqué en une fois, en caractères, au plus pour le plus gros profil (mémoire et temps du masquage).
pub const AI_REDACT_CHARS_CEILING: usize = 200_000;
/// IA : jetons d'entrée qu'un profil doit laisser, au moins : consignes, un sommaire utile, une question et la plus longue
/// fiche (ADR 0029).
pub const AI_INPUT_TOKENS_MIN: u32 = 10_000;
/// IA : part du contexte laissée en marge (gabarit de discussion du serveur, écart de l'estimation) : un huitième.
pub const AI_CONTEXT_MARGIN_DIVISOR: u32 = 8;
/// IA : nom d'un profil de modèle, en caractères au plus.
pub const AI_PROFILE_NAME_MAX_CHARS: usize = 40;
/// IA, contrat de sortie (AI §4) : réponse, question au contact et extrait cité, en caractères au plus ; extrait, au moins
/// (plus court, il se trouve partout) ; citations au plus ; confiance déclarée par le modèle, en %, au moins.
pub const AI_ANSWER_MAX_CHARS: usize = RESPONSE_TEXT_MAX_CHARS;
pub const AI_CLARIFY_MAX_CHARS: usize = 500;
pub const AI_QUOTE_MAX_CHARS: usize = 200;
pub const AI_QUOTE_MIN_CHARS: usize = 12;
pub const AI_CITATIONS_MAX: usize = 10;
pub const AI_CONFIDENCE_MIN_PERCENT: u8 = 60;
/// IA : lettres à partir desquelles une réponse dont la langue n'est pas reconnue est refusée.
pub const AI_LANGUAGE_SURE_LETTERS: usize = 40;
/// IA, fiche vers un modèle externe (ADR 0026) : choix par liste au plus ; code d'un choix, en octets au plus.
pub const AI_FORM_CHOICES_MAX: usize = 100;
pub const AI_FORM_CODE_MAX_BYTES: usize = 40;
/// IA : jetons écrits pour une fiche, au plus.
pub const AI_FORM_OUTPUT_TOKENS: u32 = 150;
/// IA : requêtes gardées par le faux modèle (tests, simulation), au plus.
pub const AI_SCRIPTED_REQUESTS_MAX: usize = 1_000;
/// IA : corps de la réponse HTTP du modèle, au plus (un brouillon fait au plus quelques Kio ; le raisonnement est inclus).
pub const AI_REPLY_MAX_BYTES: usize = 256 * KIB;
/// IA : délai d'un appel au modèle, au plus (configurable en dessous ; le modèle local met 1 à 3 minutes sur le staging).
pub const AI_CALL_TIMEOUT_MAX: Duration = Duration::from_mins(10);
/// Service d'IA saisi à l'écran (ADR 0031) : adresse et clé, en octets au plus ; essais par quart d'heure, au plus.
pub const AI_ADDRESS_MAX_BYTES: usize = 300;
pub const AI_KEY_MAX_BYTES: usize = 512;
pub const AI_TESTS_MAX: i32 = 10;
pub const AI_TESTS_WINDOW: Duration = Duration::from_mins(15);
/// Un essai : sortie en jetons (un modèle qui réfléchit en dépense avant son mot), et délai.
pub const AI_TEST_OUTPUT_TOKENS: u32 = 1_000;
pub const AI_TEST_TIMEOUT: Duration = Duration::from_secs(40);
/// IA : attente d'une réponse écrite par le service extérieur.
pub const AI_SERVICE_TIMEOUT: Duration = Duration::from_secs(90);
/// Appels au modèle qu'il faut au moins pour une réponse écrite par le modèle du serveur : second avis sur la demande, choix des
/// textes, rédaction, second avis sur la réponse.
pub const AI_DRAFT_CALLS_MIN: u32 = 4;
/// Appels au modèle qu'il faut au moins pour une réponse écrite par un service extérieur : second avis sur
/// la demande, choix des textes, fiche, rédaction, second avis sur la réponse.
pub const AI_SERVICE_CALLS_MIN: u32 = 5;
/// La confirmation du service : adresse, modèle et clé.
pub const AI_SERVICE_FORM_MAX_BYTES: usize = 2 * KIB;
/// Relais vers les services d'IA (ADR 0031) : demande d'ouverture, puis début du TLS, en octets au plus.
pub const AI_RELAY_HEAD_MAX_BYTES: usize = KIB;
pub const AI_RELAY_HELLO_MAX_BYTES: usize = 16 * KIB;
/// Relais : attente de sa réponse par l'application, au plus ; un peu plus que ce qu'il se donne pour ouvrir.
pub const AI_RELAY_ANSWER_TIMEOUT: Duration = Duration::from_secs(25);
/// Relais : temps pour ouvrir un passage (demande, nom, connexion, début du TLS), puis pour s'en servir, au plus.
pub const AI_RELAY_OPEN_TIMEOUT: Duration = Duration::from_secs(20);
pub const AI_RELAY_TUNNEL_MAX: Duration = Duration::from_mins(11);
pub const AI_RELAY_ACCEPT_PAUSE: Duration = Duration::from_millis(100);
/// Relais : passages ouverts en même temps ; noms ajoutés sur le serveur ; au plus.
pub const AI_RELAY_TUNNELS_MAX: usize = 16;
pub const AI_RELAY_EXTRA_HOSTS_MAX: usize = 20;
/// IA : nom du modèle dans la configuration, en caractères au plus.
pub const AI_MODEL_NAME_MAX_CHARS: usize = 200;
// Une réponse longue passe le nettoyage du message du formulaire avant d'être mesurée.
const _: () = assert!(BOT_LONG_ANSWER_MAX_CHARS < WIDGET_MAX_MESSAGE_CHARS);
const _: () = assert!(BOT_PATH_QUESTIONS_MAX < BOT_PATH_SCREENS_MAX);
// Une marche tient dans un parcours, un parcours dans le bot.
const _: () = assert!(BOT_PATH_SCREENS_MAX < BOT_PATH_BLOCKS_MAX && BOT_PATH_BLOCKS_MAX < BOT_FLOW_BLOCKS_MAX);
const _: () = assert!(BOT_FLOW_BLOCKS_MAX <= BOT_BLOCKS_MAX);
const _: () = assert!(BOT_PATH_SCREENS_ADVICE < BOT_PATH_SCREENS_MAX && BOT_FLOW_BLOCKS_ADVICE < BOT_FLOW_BLOCKS_MAX);

// Rôles et droits (SPEC §0, ADR 0020) : durée d'un droit en plus « mettre en ligne » ou « relancer le bot », en jours de 24 h écoulées.
pub const GRANT_MIN_DAYS: u16 = 1;
pub const GRANT_MAX_DAYS: u16 = 90;
/// Écran Équipe (P5-T14d2b) : corps JSON d'un geste sur un compte (rôle, accès, au plus huit droits en plus).
pub const TEAM_FORM_MAX_BYTES: usize = KIB;
/// Formulaire de la page des réglages (P2-T8a) : onze nombres au plus.
pub const SETTINGS_FORM_MAX_BYTES: usize = KIB;
/// Fichier des réglages (P2-T42b), au plus : tous ses textes pleins en font moins de 16 Kio.
pub const SETTINGS_FILE_MAX_BYTES: usize = 32 * KIB;
/// Le même fichier dans un formulaire : un octet en prend trois (`%XX`).
pub const SETTINGS_FILE_FORM_MAX_BYTES: usize = 3 * SETTINGS_FILE_MAX_BYTES + KIB;

/// Corps du formulaire de l'association (P2-T34) : ses champs pleins, encodés, en font moins de 10 Kio.
pub const ORGANISATION_FORM_MAX_BYTES: usize = 16 * KIB;
/// Formulaire du nom de l'outil : au plus 12 octets par caractère une fois encodé.
pub const TOOL_NAME_FORM_MAX_BYTES: usize = KIB;
/// Formulaire du formulaire de contact (P2-T37a) : une liste pleine de domaines jetables y tient.
pub const PUBLIC_FORM_MAX_BYTES: usize = 512 * KIB;
/// Page d'invitation (P5-T14d2b4) : liens vivants montrés au plus.
pub const OPEN_INVITATIONS_MAX: u16 = 100;
/// Annonces d'équipe, du compte et du bot par email (P5-T14e1), tant qu'aucune annonce n'est jamais partie : après ce délai,
/// elles sont abandonnées, pour que l'allumage de l'envoi n'envoie pas d'un coup celles de toute l'installation. Ensuite, elles
/// ne le sont plus jamais (P2-T40a) : l'email dit quand le fait a eu lieu. Un avis de demande suit le réglage `notice_keep_hours` (P2-T40a), sans limite au départ. Compté depuis l'instant du changement (`at_us`), sinon depuis la mise en file.
pub const NOTICE_MAX_AGE: Duration = Duration::from_hours(24);
/// Mention ou assignation (`Notice::GROUPED`) : gardée au moins ce délai, même si le réglage est plus court. Elle peut attendre le
/// résumé quotidien (P2-T12d), 25 h la nuit du passage à l'heure d'hiver, puis la fin des heures calmes. Au-delà, un avis de
/// demande ne part plus seul : une panne l'a retenu, `store::notices::gather` réunit tous ceux de l'agent en un email.
pub const NOTICE_LATE_AFTER: Duration = Duration::from_hours(48);
/// Annonce refusée définitivement (5xx) par le serveur d'envoi (P2-T40a6) : délai avant le nouvel essai. Le refus peut viser
/// l'expéditeur, donc la boîte, et non la personne : l'annonce attend que la boîte soit corrigée.
pub const NOTICE_REFUSED_RETRY: Duration = Duration::from_hours(1);
/// Destinataires différents dont une boîte a vu refuser définitivement (5xx) la réponse ou l'accusé, sans que rien n'en parte
/// depuis, avant que la surveillance la dise bloquée (P2-T40a7) : une ou deux adresses fausses ne prouvent rien.
pub const REFUSED_RECIPIENTS_ALERT: u32 = 3;
/// Résumé quotidien (P2-T12d) : demandes citées au plus par liste ; au-delà, l'email dit qu'il y en a d'autres.
pub const DIGEST_LISTED_MAX: u16 = 50;
/// … et avis réunis au plus dans un résumé ; le reste attend le suivant.
pub const DIGEST_NOTICES_MAX: u16 = 1_000;
/// … et résumés écrits au plus par passage du travailleur des annonces.
pub const DIGEST_BATCH_MAX: u16 = 50;
/// Heures calmes d'un agent (P2-T12f2), au plus : bien moins que le plus court `notice_keep_hours` (24 h), sinon un avis retenu
/// serait abandonné avant de partir. La même borne est écrite dans la migration 0162.
pub const QUIET_HOURS_MAX: Duration = Duration::from_hours(16);
/// Nom de fuseau horaire (`America/Argentina/ComodRivadavia` en fait 32) ; même borne en base.
pub const TIME_ZONE_MAX_BYTES: usize = 64;
/// Chiffres de chaque partie d'un numéro de version (`domain::updates`), comme `deploy/version.sh` ; même borne en base.
pub const RELEASE_PART_MAX_DIGITS: usize = 6;
/// Une vérification des mises à jour a lieu chaque jour : plus ancienne, l'écran dit que la minuterie du serveur s'est arrêtée (P2-T52b).
pub const UPDATE_CHECK_LATE_AFTER: Duration = Duration::from_hours(50);
/// Dans un cluster (P2-T53e), regard au fichier que dépose la vérification quotidienne, et sa taille : la liste (1 Mio, comme
/// `update.sh`) et sa première ligne.
pub const UPDATE_LIST_INTERVAL: Duration = Duration::from_mins(10);
pub const UPDATE_LIST_MAX_BYTES: u64 = 1024 * 1024 + 64;
/// Rappel de relecture des articles (P4-T5, F-KB-3) : tant qu'il en reste à relire (délai réglé,
/// `service_settings::Reminders`), chaque administrateur est prévenu au plus une fois par période de 30 jours.
pub const KB_REVIEW_REMINDER_EVERY: Duration = Duration::from_hours(30 * 24);
/// Annonces d'équipe (P5-T14e1a) : lignes closes ou abandonnées au plus, de chaque sorte, par balayage.
pub const NOTICE_SWEEP_MAX: u32 = 100;

// Barre de parole (P1-T21d2) : une phrase d'ordre, pas un texte. Au-delà, rien n'est compris.
pub const PAROLE_MAX_CHARS: usize = 200;
pub const PAROLE_MAX_WORDS: usize = 24;
/// Mots au plus du nom d'un collègue dans un ordre : au-delà, c'est une phrase, pas un nom.
pub const PAROLE_NAME_MAX_WORDS: usize = 3;
/// « Demander » (P1-T25b) : attente au plus d'une phrase lue par le modèle ; une page l'attend, un brouillon non.
pub const AI_ORDER_TIMEOUT: Duration = Duration::from_secs(60);
/// « Dis-lui que… » (P1-T25c) : sortie du modèle, en jetons, et longueur du texte proposé, au plus. Une phrase dictée fait une courte réponse.
pub const AI_TELL_OUTPUT_TOKENS: u32 = 400;
pub const AI_TELL_MAX_CHARS: usize = 600;
/// IA (P6-T4a) : une demande arrivée depuis plus longtemps n'est plus lue pour proposer une étiquette ; allumer la fonction ne relit donc pas
/// tout l'historique.
pub const AI_TAG_MAX_AGE: Duration = Duration::from_hours(24);
/// Ces lectures s'arrêtent quand il reste un appel du jour sur tant, pour ne pas priver les agents de l'IA.
pub const AI_TAG_CALLS_SHARE: u32 = 2;
/// Attente au plus d'une lecture : elle retarde le brouillon qu'un agent demanderait entre-temps.
pub const AI_TAG_TIMEOUT: Duration = Duration::from_secs(60);
/// Dépense de ces lectures : gardée plus d'un jour, le budget est celui du jour.
pub const AI_ORDERS_KEEP: Duration = Duration::from_hours(48);
const _: () = assert!(AI_ORDERS_KEEP.as_secs() > 24 * 3_600);
/// Voix (P1-T25d, ADR 0021) : un enregistrement WAV, 16 bits, un canal, 16 kHz, de 0,3 à 15 secondes, en-tête de 44 octets compris.
pub const VOICE_SAMPLES_PER_SEC: u32 = 16_000;
pub const VOICE_CLIP_SECS: u32 = 15;
pub const VOICE_HEADER_BYTES: usize = 44;
pub const VOICE_CLIP_MIN_BYTES: usize = VOICE_HEADER_BYTES + 9_600;
pub const VOICE_CLIP_MAX_BYTES: usize = VOICE_HEADER_BYTES + (VOICE_SAMPLES_PER_SEC * VOICE_CLIP_SECS * 2) as usize;
const _: () = assert!(VOICE_CLIP_MAX_BYTES < HTTP_BODY_MAX_BYTES);
/// Voix : en dessous de ce niveau (sur 32 767), le micro est coupé. Un modèle invente des mots sur un silence.
pub const VOICE_SILENCE_PEAK: u16 = 300;
/// Voix : attente au plus du texte ; nos mots et les noms de l'équipe donnés au modèle, au plus.
pub const VOICE_TIMEOUT: Duration = Duration::from_secs(30);
pub const VOICE_HINTS_MAX_CHARS: usize = 400;
/// Formulaire de la barre : la phrase la plus longue, encodée (4 octets par caractère, `%XX`), et une marge.
pub const PAROLE_FORM_MAX_BYTES: usize = PAROLE_MAX_CHARS * 4 * 3 + KIB;

// Recherche de demandes (P1-T21e1, SPEC F-SEARCH-2) : la page lit au plus tant de demandes, les plus récentes ; le
// regroupement et l'aperçu se font sur elles seules.
pub const SEARCH_TEXT_MAX_CHARS: usize = 100;
pub const SEARCH_RESULTS_MAX: u16 = 200;
/// Période par défaut, en jours de 24 h écoulées, sur la dernière activité.
pub const SEARCH_PERIOD_DAYS: u32 = 30;
/// Caractères au plus de l'aperçu du dernier message du contact.
pub const SEARCH_PREVIEW_CHARS: u16 = 280;
/// Demandes montrées par groupe avant « N autres ».
pub const SEARCH_GROUP_SHOWN: usize = 3;

// Gestes en lot de la page « Demandes » (P1-T21e2, SPEC F-SEARCH-3) : au plus tant de demandes par geste, chacune
// écrite seule. Une seule case est envoyée par demande (une ligne de plusieurs groupes n'en envoie qu'une), plus les
// champs du geste et de la recherche ; les mots cherchés y comptent jusqu'à 12 octets par caractère encodé.
pub const BULK_PICKS_MAX: usize = 50;
pub const BULK_FORM_MAX_FIELDS: usize = BULK_PICKS_MAX + 8;
pub const BULK_FORM_MAX_BYTES: usize = 16 * KIB;

// Chiffres de l'équipe (P2-T6a, SPEC F-REPORT-1) : semaines UTC entières, au plus 13 à l'écran.
pub const REPORT_WEEKS_MAX: u8 = 13;
/// Tendance : écart à la moyenne de tant de semaines précédentes.
pub const REPORT_TREND_WEEKS: u8 = 13;
/// Stock par âge depuis l'ouverture : moins de 3 jours, de 3 à 7 jours (bornes comprises), plus de 7 jours.
pub const REPORT_STOCK_YOUNG: Duration = Duration::from_hours(72);
pub const REPORT_STOCK_OLD: Duration = Duration::from_hours(168);
/// Réouverture : un retour au plus tant après la résolution (7 jours pile compris ; au 8ᵉ jour, plus rien).
pub const REPORT_RETURN_WINDOW: Duration = Duration::from_hours(168);
/// Faits de demandes lus au plus pour un calcul (demandes ouvertes dans la période ou qui ont pu y changer de statut) ;
/// au-delà, le calcul est refusé plutôt que faux. Ordre de grandeur attendu : quelques centaines par semaine. La
/// tendance et le stock ne sont pas bornés par elle : la base les compte et rend au plus 13 lignes pour l'une,
/// 13 × 3 × 3 pour l'autre ; leur travail suit le nombre de demandes de la période (index de la migration 0071).
pub const REPORT_CONVERSATIONS_MAX: usize = 250_000;
/// Petits nombres (F-REPORT-5) : sous le premier, un nombre se lit « moins de 5 » ; sous le second, aucun pourcentage.
pub const REPORT_SMALL_COUNT: u64 = 5;
pub const REPORT_PERCENT_MIN: u64 = 20;
/// Périodes offertes à l'écran et dans l'export, en semaines ; la première par défaut.
pub const REPORT_PERIODS: [u8; 2] = [4, REPORT_WEEKS_MAX];
/// Exports CSV par compte et par fenêtre : chacun écrit une ligne d'audit ; au-delà, refus sans lecture ni ligne.
pub const REPORT_EXPORT_MAX_PER_WINDOW: u32 = 30;
pub const REPORT_EXPORT_WINDOW: Duration = Duration::from_hours(1);

// Accusé de réception automatique (P1-T16a, EMAIL §4.2).
/// Accusés écrits au plus par heure glissante, toutes boîtes et adresses confondues : quelqu'un qui usurpe mille adresses
/// ne nous fait pas écrire à mille inconnus. Au-delà, rien n'est envoyé et une alerte est journalisée.
pub const ACK_MAX_PER_HOUR: u32 = 60;
/// Un email daté de plus longtemps (ancienne boîte relevée pour la première fois) ne reçoit pas d'accusé, et un accusé
/// pas encore parti après ce délai est abandonné : il tromperait, arrivé trop tard.
pub const ACK_MAX_AGE: Duration = Duration::from_hours(24);
/// Avance admise de l'horloge de l'expéditeur : daté de plus loin dans le futur, l'âge d'un email est inconnu.
pub const ACK_CLOCK_SKEW: Duration = Duration::from_hours(1);
/// Accusés du formulaire de contact (P3-T1c), par heure pleine (UTC) : en tout, et vers un même domaine. Comptés à part de
/// `ACK_MAX_PER_HOUR` : n'importe qui peut taper l'adresse d'un autre, et un afflux ici ne prive pas les emails des leurs.
pub const WIDGET_ACK_MAX_PER_HOUR: u32 = 30;
pub const WIDGET_ACK_DOMAIN_MAX_PER_HOUR: u32 = 15;
/// Heures pleines suivantes où un accusé au-delà de ces bornes peut attendre son tour (P3-T1d2) ; toutes prises, il est
/// abandonné. Le dernier départ possible laisse au moins une heure d'essais avant `ACK_MAX_AGE`.
pub const WIDGET_ACK_DEFER_MAX_HOURS: u32 = 3;
/// Jeton de suivi d'une demande du formulaire (SPEC F-WIDGET-4) : 128 bits, valable 90 jours après la dernière activité.
pub const TRACKING_TOKEN_BYTES: usize = 16;
pub const TRACKING_TOKEN_VALIDITY: Duration = Duration::from_hours(90 * 24);
/// Échanges montrés par la page de suivi, les plus récents (P3-T3).
pub const TRACKING_MESSAGES_MAX: u32 = 100;
/// Messages écrits depuis la page de suivi d'une demande, par heure ; et durée pendant laquelle le même texte n'est pris qu'une
/// fois (double clic, page rechargée).
pub const TRACKING_REPLIES_PER_HOUR: u32 = 10;
pub const TRACKING_REPEAT_WINDOW: Duration = Duration::from_mins(10);
/// Requêtes de la page de suivi, gestes compris, par IP et par réseau, par `WIDGET_RATE_WINDOW`.
pub const TRACKING_RATE_PER_IP: u32 = 60;
pub const TRACKING_RATE_PER_NETWORK: u32 = 300;

// Bulletins d'incident (P4-T4). Le nombre de symptômes, les textes et la durée sont aussi des CHECK (migration 0127).
pub const BULLETIN_TEXT_MAX_CHARS: usize = 2_000;
pub const BULLETIN_SYMPTOMS_MAX: usize = 10;
pub const BULLETIN_SYMPTOM_MAX_CHARS: usize = 40;
/// Plus longue durée prévue : 30 jours.
pub const BULLETIN_HOURS_MAX: u32 = 720;
/// Bulletins montrés à l'équipe, les plus récents d'abord ; bulletins gardés au plus.
pub const BULLETINS_LISTED_MAX: i64 = 50;
pub const BULLETINS_MAX: i64 = 2_000;
/// Formulaire d'un bulletin : toutes les langues de l'écran, encodées (l'arabe prend 6 octets par lettre).
pub const BULLETIN_FORM_MAX_BYTES: usize = 256 * KIB;
/// Trois champs par langue, trois autres, ceux du protocole, et une case par produit du catalogue (P4-T4f).
pub const BULLETIN_FORM_MAX_FIELDS: usize = 64 + CATALOGUE_ITEMS_MAX;
/// Réponse groupée (P4-T4c) : demandes montrées et envoyées par geste au plus ; le reste vient au geste suivant.
pub const BULLETIN_REPLY_BATCH_MAX: usize = BULK_PICKS_MAX;
/// Une case par demande, au plus autant de langues, le geste et le compte montré.
pub const BULLETIN_REPLY_FORM_MAX_FIELDS: usize = 2 * BULLETIN_REPLY_BATCH_MAX + 4;
/// Un texte de `REPLY_MAX_CHARS` dans chacune de quatre langues, encodé (l'arabe prend 6 octets par lettre).
pub const BULLETIN_REPLY_FORM_MAX_BYTES: usize = 512 * KIB;

// Centre d'aide (P4-T1a). Recopiées dans les CHECK de la migration 0096 (P4-T1b) : ne les baisser qu'avec une migration.
pub const ARTICLE_TITLE_MAX_CHARS: usize = 150;
/// Texte Markdown d'un article ; un article arabe de 64 Kio fait environ 30 000 caractères.
pub const ARTICLE_BODY_MAX_BYTES: usize = 64 * KIB;
/// Formulaire d'un article (P4-T1f) : texte, titre et champs courts encodés. Un octet du texte en prend trois (`%XX`), et
/// un saut de ligne six (`%0D%0A`) : le plus long texte admis passe toujours.
pub const ARTICLE_FORM_MAX_BYTES: usize = 6 * ARTICLE_BODY_MAX_BYTES + 4 * KIB + ARTICLE_INFO_FORM_MAX_BYTES;
/// Informations d'un article (P4-T1f2b) : celles qu'on envoie, et celles qu'on avait lues.
pub const ARTICLE_INFO_FORM_MAX_BYTES: usize = 8 * KIB;
/// Champs lus dans un formulaire d'article : un geste envoie le texte et les informations affichés, soit 16 champs.
pub const ARTICLE_FORM_MAX_FIELDS: usize = 16;
/// Aperçus et comparaisons de versions d'articles calculés en même temps ; au-delà, l'éditeur demande de recommencer.
pub const ARTICLE_PREVIEWS_MAX: usize = 4;
/// Création d'une collection (un titre et une adresse encodés), et ordre des collections.
pub const COLLECTION_FORM_MAX_BYTES: usize = 4 * KIB;
/// Titres d'une collection, un champ par langue (P4-T1f2c) : le plus long titre admis passe dans chaque langue.
pub const COLLECTION_TITLES_FORM_MAX_BYTES: usize = 64 * KIB;
pub const ARTICLE_SLUG_MAX_BYTES: usize = 80;
/// Langues d'un article, au plus : autant que pour une réponse de la bibliothèque.
pub const ARTICLE_LANGUAGES_MAX: usize = RESPONSE_LANGUAGES_MAX;
pub const KB_COLLECTIONS_MAX: usize = 50;
/// Articles, une page par langue, archivés compris : environ 60 sujets repris d'Intercom, avec une large marge.
pub const ARTICLES_MAX: usize = 2_000;
/// Identifiant d'un objet repris d'un ancien outil (P4-T3a) ; recopiée dans le CHECK de la migration 0174.
pub const IMPORT_KEY_MAX_BYTES: usize = 100;
/// Fichier des articles à reprendre, sans les images : `ARTICLES_MAX` pages de 30 Kio en moyenne.
pub const HELP_IMPORT_MAX_BYTES: usize = 64 * MIB;
/// Ancienne adresse d'un article repris (P4-T3b), décodée ; recopiée dans le CHECK de la migration 0177.
pub const OLD_PATH_MAX_BYTES: usize = 500;
/// Anciennes adresses d'une langue d'un article.
pub const ARTICLE_OLD_PATHS_MAX: usize = 10;
/// Captures d'écran d'une réponse type (P1-T21f6) : il reste toujours de la place pour un fichier de l'agent
/// (`REPLY_FILES_MAX`). Leur poids total tient dans un email (`REPLY_FILES_TOTAL_MAX_BYTES`).
pub const RESPONSE_IMAGES_MAX: usize = 3;
/// Fichier des réponses types à reprendre (P4-T3c) : `RESPONSE_LIST_MAX` réponses de 30 Kio en moyenne.
pub const RESPONSE_IMPORT_MAX_BYTES: usize = 16 * MIB;
/// Versions publiées d'un article : une par semaine pendant près de 20 ans.
pub const ARTICLE_VERSIONS_MAX: i32 = 1_000;
/// Produits, ou plateformes, d'un article (P4-T1c) ; recopiée dans le CHECK de la migration 0099.
pub const ARTICLE_CODES_MAX: usize = 10;
pub const ARTICLE_CODE_MAX_BYTES: usize = 40;
/// Rendu d'un article (P4-T1d) : éléments ouverts les uns dans les autres (listes, citations, gras), au plus.
pub const ARTICLE_HTML_MAX_DEPTH: usize = 32;
/// HTML rendu, au plus : quatre fois le plus long texte ; un article ordinaire ne double pas.
pub const ARTICLE_HTML_MAX_BYTES: usize = 4 * ARTICLE_BODY_MAX_BYTES;
/// Ancre d'un titre, en caractères, sans son préfixe ni son numéro.
pub const ARTICLE_ANCHOR_MAX_CHARS: usize = 80;
/// Minutage d'une vidéo, en secondes : 24 h ; au-delà, le lien mène au début.
pub const ARTICLE_VIDEO_START_MAX_SECONDS: u32 = 86_400;
/// Images d'un article (P4-T1e), différentes, au plus.
pub const ARTICLE_IMAGES_MAX: usize = 20;
/// Texte de remplacement tapé dans l'éditeur (P4-T1f3b) : deux phrases ; l'article, lui, reste borné par son texte.
pub const ARTICLE_IMAGE_TEXT_MAX_CHARS: usize = 300;
/// Une image envoyée : une photo de téléphone entière. Recopiée dans les CHECK de la migration 0107, comme la suivante.
pub const ARTICLE_IMAGE_MAX_BYTES: usize = 10 * MIB;
/// Sa copie PNG, la seule servie : une photo de 1600 × 1600 à gros grain y tient ; au-delà, refusée comme trop lourde.
pub const ARTICLE_IMAGE_COPY_MAX_BYTES: usize = 8 * MIB;
/// Images gardées en base au départ, et le plus que l'écran permet (P2-T58, `service_settings::ImageRoom`). Celles de toute version
/// publiée un jour y restent (OPERATIONS §3).
pub const ARTICLE_IMAGES_STORED_USUAL: u32 = 1_000;
pub const ARTICLE_IMAGES_STORED_MAX: u32 = 3_000;
/// Leur poids total, lui, ne se règle pas : la sauvegarde de la base les emporte.
pub const ARTICLE_IMAGES_STORED_MAX_BYTES: i64 = 2 * 1024 * 1024 * 1024;
/// Une image que rien ne cite est effacée ce temps après son envoi, par lots, à chaque passage de la purge.
pub const ARTICLE_IMAGE_UNUSED_AFTER: Duration = Duration::from_hours(30 * 24);
pub const ARTICLE_IMAGE_PURGE_BATCH_MAX: u16 = 100;
/// Logo de l'organisation (P2-T35b) : le fichier envoyé, puis sa copie PNG, lue par chaque visiteur. Un dessin de 1 000 pixels de
/// côté y tient ; une photo, non. La copie est recopiée dans le CHECK de la migration 0199.
pub const LOGO_FILE_MAX_BYTES: usize = 2 * MIB;
pub const LOGO_MAX_BYTES: usize = 512 * KIB;
/// Liens et images écartés que le rendu signale à l'auteur, au plus.
pub const ARTICLE_DROPPED_MAX: usize = 50;
/// Historique d'un article (P4-T1g) : versions lues par page.
pub const ARTICLE_VERSIONS_PAGE_SIZE: usize = 50;
/// Différences entre deux textes (`text_diff`) : au plus ce nombre de cases (lignes différentes de l'un × de l'autre,
/// début et fin communs retirés) ; au-delà, le milieu entier est montré retiré puis ajouté.
pub const ARTICLE_DIFF_MAX_CELLS: usize = 4_000_000;
/// Lignes identiques gardées autour de chaque changement.
pub const ARTICLE_DIFF_CONTEXT_LINES: usize = 3;
/// Lignes d'une différence affichées sur une page ; les suivantes sont seulement comptées.
pub const ARTICLE_DIFF_ROWS_MAX: usize = 2_000;

/// Centre d'aide public (P4-T2a). Pages, puis images, par minute et par IP : large, car une mosquée partage une seule IP,
/// et une page montre jusqu'à `ARTICLE_IMAGES_MAX` images.
pub const HELP_WINDOW: Duration = Duration::from_secs(60);
pub const HELP_PAGES_MAX_PER_IP: u32 = 120;
pub const HELP_IMAGES_MAX_PER_IP: u32 = 600;
/// Les mêmes, par réseau (/48 en IPv6, /24 en IPv4) : dix fois plus, car un opérateur met beaucoup de monde derrière peu
/// d'adresses.
pub const HELP_PAGES_MAX_PER_PREFIX: u32 = 1_200;
pub const HELP_IMAGES_MAX_PER_PREFIX: u32 = 6_000;
/// Lectures de la base par le public en même temps : le reste des connexions va à l'équipe.
pub const HELP_READS_MAX: usize = 4;
/// Une lecture de la base par le public, au plus : la base la coupe ensuite (`store::help_public::BEGIN`).
pub const HELP_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Images envoyées en même temps, dans tout le processus : chacune garde sa copie en mémoire jusqu'au dernier octet parti.
pub const HELP_IMAGES_SENT_MAX: usize = 8;
/// Les mêmes pour un seul réseau : un visiteur lent ne prend pas toutes les places.
pub const HELP_IMAGES_SENT_MAX_PER_PREFIX: usize = 4;
/// Images que le bot montre avec un même écran (P5-T15f) : elles partent toutes à la fois, sans qu'une attende une place.
pub const BOT_SCREEN_IMAGES_MAX: usize = 4;
const _: () = assert!(BOT_SCREEN_IMAGES_MAX <= HELP_IMAGES_SENT_MAX_PER_PREFIX);
/// Images de brouillon envoyées en même temps à l'équipe, en plus : le public ne prend jamais ces places.
pub const HELP_DRAFT_IMAGES_SENT_MAX: usize = 4;
/// Envoi complet d'une image, au plus ; une lecture plus lente est coupée.
pub const HELP_IMAGE_SEND_MAX: Duration = Duration::from_secs(30);
/// Morceaux d'une image donnés au réseau et pas encore partis : en nombre, puis la taille d'un seul.
pub const HELP_IMAGE_CHUNKS_MAX: usize = 4;
pub const HELP_IMAGE_CHUNK_BYTES: usize = 64 * KIB;
/// Rendus gardés en mémoire, en nombre et en octets : ceux des articles, et autant pour les listes (accueils, collections,
/// `sitemap.xml`).
pub const HELP_CACHE_MAX_PAGES: usize = 200;
pub const HELP_CACHE_MAX_BYTES: usize = 16 * MIB;
/// Rendus calculés en même temps.
pub const HELP_RENDERS_MAX: usize = 2;
/// Attente d'une place (lecture, rendu ou image) au plus, puis 503.
pub const HELP_PLACE_WAIT: Duration = Duration::from_secs(2);
pub const HELP_DESCRIPTION_MAX_CHARS: usize = 160;
/// Articles montrés sous chaque sujet de l'accueil public (P4-T6) ; au-delà, un lien mène à tout le sujet.
pub const HELP_HOME_ARTICLES_MAX: usize = 5;
/// Une liste sert aussi longtemps sans relire la base : un article dépublié en part après ce délai.
pub const HELP_LISTS_KEPT: Duration = Duration::from_secs(10);
/// Attente de la base par l'accueil du cadre (P3-T5), en tout : au-delà, la page part sans bulletin ni recherche.
pub const WIDGET_HOME_WAIT: Duration = Duration::from_secs(2);
/// Part de cette attente laissée au bot : au-delà, l'accueil part sans son entrée.
pub const WIDGET_HOME_BOT_WAIT: Duration = Duration::from_millis(500);
const _: () = assert!(WIDGET_HOME_BOT_WAIT.as_millis() < WIDGET_HOME_WAIT.as_millis());
/// Chargement de la version en marche du bot (P5-T4b), en tout ; après un échec, le formulaire sert `BOT_LOAD_RETRY` avant un nouvel essai.
pub const BOT_LOAD_TIMEOUT: Duration = Duration::from_secs(10);
pub const BOT_LOAD_RETRY: Duration = Duration::from_secs(30);
/// Une version remplacée du bot : le parcours commencé avant se joint encore à une demande (BOT §9).
pub const BOT_TRAIL_KEPT: Duration = Duration::from_hours(24);
/// Recherches du public en même temps : chacune relit tous les textes d'une langue (P4-T2b, 0,1 s pour 300 articles).
pub const HELP_SEARCHES_MAX: usize = 2;
/// Réponses montrées pour une recherche.
pub const HELP_SEARCH_RESULTS_MAX: usize = 20;
/// Articles montrés à un agent sous sa recherche de demandes (P2-T29a).
pub const AGENT_SEARCH_ARTICLES_MAX: usize = 5;
/// Mots montrés avant le mot trouvé, dans l'extrait d'une réponse.
pub const HELP_EXCERPT_WORDS_BEFORE: usize = 6;
/// `sitemap.xml` : au-delà, les articles suivants n'y sont pas. Un article en trois langues y prend environ 1,5 Kio.
pub const HELP_SITEMAP_MAX_BYTES: usize = 8 * MIB;

/// « Cette page vous a-t-elle aidé ? » (P4-T2c, F-HC-3) : commentaire facultatif, corps du formulaire, avis par heure et
/// par IP puis par réseau.
pub const ARTICLE_FEEDBACK_COMMENT_MAX_CHARS: usize = 500;
pub const ARTICLE_FEEDBACK_FORM_MAX_BYTES: usize = 8 * KIB;
pub const ARTICLE_FEEDBACK_WINDOW: Duration = Duration::from_hours(1);
pub const ARTICLE_FEEDBACK_MAX_PER_IP: u32 = 10;
pub const ARTICLE_FEEDBACK_MAX_PER_PREFIX: u32 = 100;
/// Avis gardés en tout : le plus ancien s'efface au-delà.
pub const ARTICLE_FEEDBACK_MAX: i64 = 100_000;
/// Derniers commentaires montrés à l'équipe sur la page d'un article.
pub const ARTICLE_FEEDBACK_SHOWN: i64 = 20;

/// Catalogue (P2-T33) : entrées d'une même sorte, retirées comprises, et rang d'affichage au plus. Recopiées dans les
/// `CHECK` de la migration 0126 (le plafond par sorte est tenu par `store::catalogue`).
pub const CATALOGUE_ITEMS_MAX: usize = 100;
pub const CATALOGUE_POSITION_MAX: u16 = 999;

/// Numéro de téléphone isolé à l'affichage (`richtext::phones`) : chiffres au moins et au plus, signes au plus entre deux
/// groupes, et chiffres à partir desquels un « 0 » après une espace commence le numéro suivant.
pub const PHONE_MIN_DIGITS: usize = 8;
pub const PHONE_MAX_DIGITS: usize = 18;
pub const PHONE_MAX_GAP: usize = 2;
pub const PHONE_FULL_DIGITS: usize = 10;

/// Salutation d'ouverture sautée dans un aperçu (`greeting`, P1-T30) : morceaux au plus (« Salam aleykoum, bonjour à tous, »),
/// et mots au plus dans chacun.
pub const GREETING_MAX_PARTS: usize = 3;
pub const GREETING_MAX_WORDS: usize = 8;
