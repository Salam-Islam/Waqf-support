# PLAN — tâches de réalisation

> Les numéros de PR cités ci-dessous (PR #n) renvoient à l'historique de développement d'origine, non publié.

Règles :
- **Une tâche = une session Claude Code = une PR** d'au plus 400 lignes de code de production hors `Cargo.lock` (règle du propriétaire, 2 déc. 2026 ; le plafond de 900 lignes au total est retiré le 7 déc. 2026 ; voir CLAUDE.md). Si c'est plus gros, découper en `a`, `b`…
- **Ordre révisé le 7 déc. 2026** (revue des décisions) : P1-T8d (socle ergonomique), T11b, T10 (notes), T12 (macros), T7 (pièces jointes), puis P2-T5 (recherche) et P2-T10 (marche parallèle) **avant** P2-T1 à P2-T4. Le reste de P2, P4 (centre d'aide, bulletins) et P6/P7 (IA) viennent après la bascule, sauf décision contraire.
- **Ordre révisé le 9 déc. 2026** (accord du conseil d'experts, validé par le propriétaire ; pas de date butoir, la qualité d'abord). Avant la marche parallèle : réveil des demandes reportées (P2-T4a, fait), surveillance des tâches de fond (P1-T18), notes internes (P1-T10), sauvegarde chiffrée hors serveur (propriétaire). Avant la bascule : bibliothèque de réponses puis macros (P1-T12), recherche avec l'arabe (P2-T5), mode ombre avec envoi coupé (P2-T10). La bascule (P8) vient juste après P2-T10 ; P3 à P7 et le reste de P2 viennent après elle. Cet ordre l'emporte sur celui du 7 déc. là où ils diffèrent.
- **Ordre complété le 14 déc. 2026** (propositions tirées des meilleures pratiques d'architecture, validées par le propriétaire le même jour). Avant la marche parallèle : email canari (P2-T17), empreinte de l'audit hors serveur (P2-T18), ligne de journal unique (P2-T19). Avec la marche parallèle : rapprochement permanent (P2-T10) et budget de vitesse (P2-T20). Le reste est noté sur sa tâche (P2-T1, P2-T8b, P6) ou sous « Après la bascule ». Jusqu'à la bascule, aucune technologie nouvelle (`docs/DECISIONS.md`).
- Ordre : on ne commence une phase que si la précédente est **verte** (CI) et validée par le propriétaire.
- Pour chaque tâche : écrire d'abord les tests listés (« Tests d'abord »), montrer qu'ils échouent, puis implémenter.
- Statut à tenir à jour dans ce fichier : `[ ]` à faire · `[~]` en cours · `[x]` fait (avec lien de PR).
- Les estimations sont en **sessions** (environ 1 à 2 h chacune), à un rythme de bénévole.

---

## P0 — Fondations (≈ 15 sessions)

Préalable : **ADR 0012 (dépendances P0) validé** par le propriétaire. La tâche du PLAN vaut demande explicite pour créer les fichiers protégés qu'elle cite
(`.github/workflows/`, `deny.toml`…) ; les modifier ensuite reste soumis à demande explicite.

**P0-T1 — Dépôt et outillage** — découpée en deux PR (décision du propriétaire, 2 déc. 2026 : le total dépassait 400 lignes).
**[x] P0-T1a** (PR #3) : workspace, `rust-toolchain.toml`, `[workspace.lints]`, `justfile`, `tools.toml`, `rustfmt.toml`, `clippy.toml`, `.editorconfig`, `deny.toml`. Tests : `ac_p0_t1_domain_has_no_io_deps`, `ac_p0_t1_direct_deps_in_adr_0012` (les dépendances directes de chaque crate figurent dans l'ADR 0012, dans la même série de version).
**[x] P0-T1b** (PR #4) : `.github/workflows/ci.yml` (dont job Kani), `renovate.json`, `.gitleaks.toml`, `.gitignore` (secrets), `[advisories]` de `deny.toml`. Test : `ac_p0_t1_traceability_complete`.
Ajout du 7 déc. 2026 (veille de décembre, accord du propriétaire) : `.cargo/config.toml` fait appliquer le délai de 3 jours par Cargo lui-même (`global-min-publish-age`, Cargo 1.100). Test : `ac_p0_t1_publish_age_three_days`.
Description commune :
Workspace (crates vides : `domain mail kb ai store web jobs app sim testkit`), `rust-toolchain.toml` (stable épinglée), `justfile`,
`rustfmt.toml`, `clippy.toml`, `deny.toml` (SECURITY §9, liste blanche = ADR 0012), `.editorconfig`, `renovate.json` (quarantaine de 3 jours), `.gitleaks.toml`,
`[workspace.lints]` dans `Cargo.toml` (`unsafe_code = "forbid"` ; `clippy::unwrap_used`, `expect_used`, `panic`, `indexing_slicing` en `deny` hors tests ;
`clippy::pedantic` sur `domain` avec ses exceptions décidées une fois ici, jamais par `#[allow]` local ;
`debug_assert!` autorisé pour les invariants en debug, la même vérification en production renvoyant une erreur et une alerte, jamais une panique),
`.github/workflows/ci.yml` minimal (fmt, clippy, nextest, deny, gitleaks, **job Kani** sur les crates modifiées, **vérification de la matrice de traçabilité**), Actions épinglées par SHA.
Tests d'abord : `ac_p0_t1_domain_has_no_io_deps` (vérifie via `cargo metadata` que `domain` ne dépend ni de tokio, ni de sqlx, ni de reqwest, ni d'axum),
`ac_p0_t1_traceability_complete` (chaque `AC-…` de SPEC figure dans `TRACEABILITY.md` avec une tâche ; chaque test cité existe une fois la tâche faite).
**[x] Maintenance** (faite le 7 déc. 2026 avec la règle des 3 jours, PR #36 : `pin-project-lite` 0.2.19 et exception retirée ; `serde_json` 1.0.157 pour RUSTSEC-2026-0649 et 0650). Texte d'origine : passer `pin-project-lite` à 0.2.19 (`cargo update -p pin-project-lite --precise 0.2.19`) et supprimer son exception de `[advisories]` dans `deny.toml` (0.2.18 retirée de crates.io le 2 déc. ; exception datée, accord du propriétaire du 2 déc. 2026). Un fil la reprend ce jour-là, seulement avec l'accord de Bello.

**P0-T2 — Types de base du domaine** — découpée en trois PR (décision du propriétaire, 2 déc. 2026 : le total dépasserait 400 lignes).
**[x] P0-T2a** (PR #5) : `EmailAddress` (strict, ASCII, minuscules ; voir EMAIL §2bis), `domain::limits` (une constante par limite, tailles en Kio/Mio), erreurs sans donnée personnelle.
Tests d'abord : `prop_email_parse_roundtrip`, `ac_p0_t2_rejects_invalid_emails` (liste de cas tordus), `prop_email_parse_total_and_canonical`, `ac_p0_t2_email_accepts_usual_addresses`, `ac_p0_t2_email_length_boundaries`, `ac_p0_t2_email_errors_and_debug_never_echo_input`, `ac_p0_t2_limits_match_docs`.
**[x] P0-T2b** (PR #6) : `ConversationId`, `AgentId`, `ContactId` (UUID à tirets seulement, rendu en minuscules, UUID nul refusé, aucune génération dans `domain`), `ConversationNumber` (`WS-1234`, de 1 à la limite de `bigint`),
`Locale` (code de langue ; sens d'écriture : `ar`, `fa`, `he`, `ur`, `ps`, `sd`, `ug`, `ckb`, `dv`, `yi`), `Timestamp` (microsecondes UTC, durées écoulées seulement : aucun calcul de calendrier écrit à la main, la crate `time` n'intervient qu'aux frontières), `Version`.
Tests d'abord : `prop_conversation_number_roundtrip`, `ac_p0_t2_rejects_invalid_conversation_numbers`, `ac_p0_t2_ids_reject_nil_and_non_canonical_forms`, un test par langue RTL (`ac_p0_t2_locale_rtl_<code>`), `ac_p0_t2_timestamp_bounds`, `ac_p0_t2_version_overflow_is_an_error_not_a_panic`.
**[x] P0-T2c** (PR #7) : traits `Clock` et `Rng` (aléa **non secret** : simulation, jitter) dans `domain::ports`, avec `FakeClock` et `SeededRng` dans `testkit` ;
port distinct `SecretRng` pour les secrets (jetons, identifiants de session, codes de récupération), **non constructible depuis une graine** : un test de compilation (`trybuild`) prouve qu'on ne peut pas utiliser `SeededRng` là où un `SecretRng` est exigé. L'adaptateur de production (`getrandom`) arrive avec le premier usage (P0-T8a).
Tests d'abord : `ac_p0_t2_seeded_rng_cannot_be_used_as_secret` (`trybuild`), `ac_p0_t2_secret_rng_has_no_unlisted_implementation`, `prop_seeded_rng_deterministic`, `ac_p0_t2_seeded_rng_matches_reference_vectors`, `ac_p0_t2_fake_clock_starts_where_told_and_advances`, `ac_p0_t2_fake_clock_never_leaves_bounds`.

**[x] P0-T2d** (PR #27) (après P0-T3, ADR 0014) : préfixe des numéros de conversation configurable au lieu de `WS-` codé en dur. Newtype `ConversationPrefix` (1 à 5 lettres majuscules ASCII) ;
`ConversationNumber` ne stocke que le nombre, l'analyse et l'affichage reçoivent le préfixe ; clé `conversation_prefix` de `config.toml` validée au démarrage (`WS` pour Waqf Support).
Tests d'abord : `ac_p0_t2_conversation_prefix_rejects_invalid`, `prop_conversation_number_roundtrip` (avec un préfixe quelconque valide), `ac_p0_t2_number_with_other_prefix_rejected`.

**[x] P0-T3 — Machine à états et décisions de base** (PR #20)
`ConversationStatus`, `transition()` (table d'ARCHITECTURE §5, avec `Reopen`, `Unsnooze`, `Spam { by: Actor }`),
`Command`/`Event` (ouvrir, note, assigner, taguer, mettre en attente, résoudre, rouvrir, réveiller, spam), `decide()` pur.
Tests d'abord : `prop_transitions_only_from_table`, `prop_version_strictly_increments`, `ac_p0_t3_pending_autoresolves`, preuves **K1, K3** (VERIFICATION §2, exécutées par le job Kani de P0-T1), tests exhaustifs de la table.

**[x] P0-T4 — Autorisation par capacités** (PR #26)
`Role`, `Actor`, capacités (`CanReply`, `CanNote`, `CanAssign`, `CanAdmin`, `CanEditKb`), constructeurs privés (`CanResolveSensitive` retirée le 9 déc. 2026 avec les demandes sensibles).
Tests d'abord : `ac_p0_t4_permission_matrix_exhaustive` (rôle × commande = SPEC §0), test de compilation (`trybuild`) prouvant qu'on ne peut pas construire une capacité hors de `authz`.
Note (relecture de sécurité de la PR #18, M4) : rendre privés les champs de `domain::audit::AuditEntry` et ne la construire que par `AuditEntry::by_agent(&capacité, …)`,
`AuditEntry::by_contact(&session_contact, …)` ou `AuditEntry::system(…)`, pour que l'acteur d'une ligne d'audit vienne toujours de l'authentification, jamais d'une requête.
Réalisé avec `Principal` (agent authentifié + rôle) au lieu d'`Actor` (déjà pris par l'auteur d'un statut) et `CanInviteAgent` (admin, préalable de P0-T8c) ; `Principal::new` réservé à la couche d'authentification (test `ac_p0_t4_principal_built_only_by_authn`).
Relecture de sécurité de la PR #26 : `Principal::new` interdit par `disallowed-methods` (`clippy.toml`, test `ac_p0_t4_principal_new_refused_by_clippy`), compte désactivé refusé (`AccountState`, `Denied::Disabled`),
capacités, `Principal` et `Command` ni `Clone` ni `Copy` (test `ac_p0_t4_capability_cannot_be_cloned`).
**`CanAssign` provisoire** (architecte, 2 déc. 2026) : il couvre « traiter » (assigner, taguer, changer le statut) faute de capacité dédiée ; à revoir quand les rôles se préciseront.

**[x] P0-T5a — Schéma : agents et authentification** (PR #9)
Complément : collation intégrée de PostgreSQL 18 pour toutes les bases (ADR 0013), test `ac_p0_t5_database_uses_builtin_collation`.
`deploy/dev/compose.yaml` (Postgres 18) ; migrations : `agents`, `sessions`, `agent_invitations`, `agent_passkeys`, `agent_recovery_codes`, `teams`, `team_members`, `settings` ; rôles SQL (`app_rw`, `app_ro`, `audit_writer`, `migrator`) et droits.
Tests d'abord : `ac_p0_t5a_roles_least_privilege` (`app_rw` ne peut ni créer ni supprimer de table), `ac_p0_t5a_tokens_stored_hashed` (INV-9 au niveau du schéma).

**[x] P0-T5b — Schéma : contacts, conversations, événements, outbox** (PR #16)
Migrations : `contacts`, `contact_emails`, `mailboxes`, `conversations` (contraintes `status_by_kind`), `messages`, `conversation_events`, `outbox`.
Tests d'abord : `ac_p0_t5b_events_append_only` (UPDATE et DELETE refusés pour `app_rw`), `ac_p0_t5b_status_author_constraints` (CHECK de `status_by_kind`).

**[x] P0-T5c — Persistance transactionnelle** (PR #29)
`store::PgRepo` : charger une conversation `FOR UPDATE`, appliquer les événements, incrémenter la version, écrire les événements et l'outbox, `NOTIFY`, en une transaction.
Fait : `decide` renvoie `Decided` (conversation, version sur laquelle la décision est prise, auteur tiré de la capacité de la commande, événements),
à champs privés : seul `decide` en fabrique (exigence de l'architecte, relecture de sécurité de P0-T4, M3). `commit` ne reçoit pas d'auteur :
il prend celui de `Decided` pour les événements et refuse une ligne d'audit d'un autre auteur (`ActorMismatch`). `PgRepo::load`, puis `PgRepo::commit(Change)` (rôle `app_rw`), qui n'accepte qu'une `Decided` ;
ordre dans la transaction : verrou de ligne, comparaison avec la version de la décision (`StaleVersion`), `apply`,
colonnes `status*` et `assignee_id`, `conversation_events` (`store::conversation::event_record` : identifiants, codes et nombres seulement), outbox fourni par l'appelant,
`pg_notify('conv_changed', id)`, puis la ligne d'audit éventuelle en dernier ; erreurs réduites au SQLSTATE. `Conversation::restore` reconstitue l'état lu.
L'ouverture (création, avec l'ingestion en P1) renvoie `Unsupported` ; les tags passent par `PgRepo::commit` depuis P1-T11b (table `tags`, migration 0019).
Tests d'abord : `ac_p0_t5c_stale_version_rejected`, `ac_p0_t5c_atomic_state_event_outbox` (panne injectée au milieu : rien n'est écrit), `ac_p0_t5c_events_have_no_personal_data` (INV-11),
`ac_p0_t5c_every_status_roundtrips`, `ac_p0_t5c_decided_only_from_decide` (test de compilation), `ac_p0_t5c_testkit_only_dev_dependency`
(`testkit::active_principal` fournit un agent aux tests de `store` ; `testkit` ne doit rester qu'une dépendance de test).

**P0-T6 — Journal d'audit chaîné** — découpée en deux PR (décision de l'architecte, 2 déc. 2026 : le total dépasserait 400 lignes de production).
Table `audit_log`, fonction `audit_append(...)` `SECURITY DEFINER` possédée par `audit_writer` qui sérialise la chaîne (ARCHITECTURE §7), chaîne de hachage,
fonction `verify_chain()`, export quotidien (fichier JSONL signé) — le stockage Object Lock vient en P2-T14.
**[x] P0-T6a** (PR #17) : migration `0003_audit_log.sql` : schéma `audit` possédé par le rôle `audit_owner` (NOLOGIN, sans membre),
table, `audit_hash`, `audit_append`, `verify_chain`, `details_ok`, déclencheurs d'ajout seul `ENABLE ALWAYS`, verrou de ligne `chain_lock` réservé à `audit_writer`, droits.
Notes de relecture (ARCHITECTE §8 et relecture de sécurité de la PR #17) : `audit_append` avec `SET search_path = pg_catalog, pg_temp` et `lock_timeout = 2s`,
`REVOKE EXECUTE … FROM PUBLIC` puis `GRANT` au seul `app_rw`, `TEMPORARY` retiré à `PUBLIC` sur la base ; `migrator` ne peut ni écrire, ni désactiver, ni supprimer le journal.
Tests d'abord : `ac_p0_t6_tamper_detected` (modifier une ligne via un super-utilisateur : `verify_chain` échoue à la bonne ligne),
`ac_p0_t6_audit_in_same_transaction` (rollback ⇒ aucune ligne d'audit), `ac_p0_t6_concurrent_appends_keep_chain` (écritures parallèles, chaîne valide),
`ac_p0_t6_canonical_hash_vector`, `ac_p0_t6_append_definer_fixed_search_path`, `ac_p0_t6_append_executable_only_by_app_rw`, `ac_p0_t6_no_temporary_for_public`,
`ac_p0_t6_audit_log_append_only`, `ac_p0_t6_chain_lock_private_and_bounded`, `ac_p0_t6_columns_reject_free_text`.
**[x] P0-T6b** (PR #18) : API Rust typée de l'audit (`domain::audit` : `AuditEntry` sans texte libre, détails bornés par `domain::limits`), `store::audit::append` dans la transaction de l'appelant.
Codes d'audit (relecture de sécurité de la PR #18, M3) : seulement depuis un littéral (`AuditCode::from_static`), pour qu'aucune saisie ne devienne un code ; `Int` est un compteur, jamais un identifiant externe.
Erreurs de `store::audit` : SQLSTATE seul, jamais le message ni le DETAIL de PostgreSQL.
Tests d'abord : `ac_p0_t6_details_reject_personal_data`, `ac_p0_t6_audit_errors_never_echo_input`, `ac_p0_t6_append_typed_entries`, `ac_p0_t6_largest_rust_details_accepted_by_database`, `ac_p0_t6_store_errors_keep_only_sqlstate`.
**[x] P0-T6c** (PR #25) : export JSONL signé, séparé de T6b pour la taille (décision de l'architecte, 2 déc. 2026). `store::audit::export_after` lit par pages de `AUDIT_EXPORT_PAGE_ROWS`,
au plus `AUDIT_EXPORT_MAX_ROWS` lignes et `AUDIT_EXPORT_MAX_BYTES` octets, avec un indicateur `complete` ; `verify_export` vérifie hors de la base la taille, la signature, l'en-tête,
le raccord à l'ancre attendue, puis la chaîne recalculée à partir de la ligne canonique de DATA_MODEL.
Format (relecture de sécurité de la PR #18, M1 et B3) : en-tête signé avec la version du format, l'identifiant de clé `kid`, `after_seq` et l'ancre (empreinte actuelle de la ligne `after_seq`) ;
ligne de fin signée avec le nombre de lignes et `complete`. L'ancre attendue est obligatoire à la vérification (`Detached` sinon) ; une ligne d'ancre disparue de la base donne `AnchorMissing`.
Signature : **HMAC-SHA-256** avec une clé dédiée (au moins 256 bits, distincte de la clé CSRF, lue comme les autres secrets), précédée du contexte `audit-export-v1` (décision de l'architecte, 2 déc. 2026).
Raison : tant que la clé de signature vit sur le même serveur, Ed25519 ne prouverait rien de plus qu'un HMAC et ajouterait une dépendance ; l'immuabilité vient de l'Object Lock (P2-T14).
Le déclenchement quotidien (job) et l'envoi vers le stockage arrivent avec P2-T14.
Tests d'abord : `ac_p0_t6_export_signed_and_chain_verifiable`, `ac_p0_t6_export_tamper_detected`, `ac_p0_t6_export_matches_canonical_vector`, `ac_p0_t6_export_key_is_long_and_hidden`,
`ac_p0_t6_export_anchored_to_previous`, `ac_p0_t6_export_bounded_in_bytes`.
Limite connue (B7) : la borne de `AUDIT_EXPORT_MAX_ROWS` n'a pas de test dédié (100 000 lignes) ; la borne en octets, testée, limite la mémoire de toute façon.
Règles d'usage de l'audit (relecture de sécurité de la PR #17), à respecter par T6b et par chaque tâche qui écrit dans l'audit (T8, T8c, P2-T9…) :
`audit_append` est appelé **en dernier** dans la transaction, en `READ COMMITTED`, avec une nouvelle tentative sur `unique_violation` et sur l'expiration du verrou ;
l'acteur est tiré du jeton de capacité (P0-T4), jamais d'une donnée d'entrée, avec un test ; `ip_hash` est un HMAC à clé (clé hors base et hors dépôt, rotation documentée), jamais `sha256(ip)`.
Suite prévue (nouvelle migration, avant la première purge, ADR à écrire) : `verify_chain` bornée (nombre de lignes) et ancrée sur la dernière empreinte d'un export signé,
pour vérifier par tranches et permettre la purge après 5 ans (SECURITY §6) sans premier maillon nul.

**P0-T7 — Squelette web sécurisé** — découpée en trois PR (le tout fait environ 600 lignes de production, au-delà de la limite de 400).
**[x] P0-T7a** (PR #10) : binaire `app`, `config.toml` (non secret), `tracing` JSON, `/healthz` et `/readyz`, middleware d'en-têtes (SECURITY §5) sur toutes les réponses.
Tests d'abord : `ac_p0_t7_security_headers_present` (snapshot des en-têtes), `ac_p0_t7_health_endpoints`, `ac_p0_t7_config_rejects_unknown_or_invalid_keys`.
**[x] P0-T7b** (PR #13) : gabarit askama de base, Fluent (FR/AR/EN, `dir` automatique), htmx 4 servi localement avec hash SRI, configuré pour la CSP stricte
(politique Trusted Types, styles d'indicateur désactivés), limite de taille du corps des requêtes, Playwright (ADR 0012, outils hors Rust) et job CI `e2e`.
Tests d'abord : `ac_p0_t7_rtl_when_ar`, `ac_p0_t7_htmx_served_with_sri`, `ac_p0_t7_body_over_limit_rejected`, `ac_p0_t7_htmx_works_under_csp` (E2E Chromium : un échange htmx fonctionne, la console ne montre aucune violation CSP ni Trusted Types).
**[x] P0-T7c** (PR #15) : secrets (`LoadCredential` ou variable d'environnement), CSRF (jeton + `Origin`), adaptateur `SecretRng` de production.
Tests d'abord : `ac_p0_t7_csrf_rejects_missing_token`, `ac_p0_t7_csrf_rejects_foreign_or_missing_origin`.

**[x] P0-T8a — Invitations et enrôlement passkey** (PR #19, PR #30, PR #31) · **[x] P0-T8b — Connexion, sessions, codes de récupération, déconnexion** (T8b1 : sessions et déconnexion, PR #39 ; T8b2a : socle de connexion, PR #41 ; T8b2b1 : connexion enregistrée en base, PR #42 ; T8b2b2 : parcours de connexion web, PR #44 ; T8b3a : codes de récupération en base, PR #45 ; T8b3b1 : codes montrés en fin d'enrôlement, PR #46 ; T8b3b2a : connexion par code, PR #47 ; T8b3b2b : ajout de passkey, PR #48 ; T8b4a : messages traduits et « déconnecter mes autres sessions », PR #49 ; T8b4b : CSRF lié à la session et rotation de sa clé, PR #50 ; T8b4c1 : ré-authentification et ajout de passkey depuis une session complète, PR #51 ; T8b4c2 : nouveaux codes de récupération, PR #52)
`webauthn-rs`, invitation à usage unique, 1 passkey obligatoire et rappel à chaque connexion tant que la 2ᵉ manque, 10 codes de récupération hachés en SHA-256 (SECURITY §3), expirations, révocation, emails d'alerte (via outbox, envoi réel en P1). Jeton CSRF lié à la session (et plus seulement au cookie `__Host-csrf`, P0-T7c) ; rotation de la clé CSRF (SECURITY §8) en acceptant l'ancienne clé pendant une période de transition.
Note (relecture de sécurité de la PR #18) : tout appel à l'audit dans T8 prend l'acteur du résultat de la vérification WebAuthn ou de la session, jamais d'un champ de requête,
avec un test (M4, à écrire dans les « Décisions à valider » de la PR) ; `IpHash` n'est construit qu'à un seul endroit, un `IpHasher` à clé dans `web`, avec un test (B5).
P0-T8a en deux PR : (1) invitation à usage unique (`store::invitations`, jeton de 256 bits par `OsSecretRng`, empreinte SHA-256, validité `limits::INVITATION_VALIDITY` = 48 h, acceptation atomique) ;
(2) enrôlement de la 1ʳᵉ passkey avec `webauthn-rs` (état d'enrôlement en mémoire bornée, 5 min, sans la fonction `danger-allow-state-serialisation`),
en deux PR : 2a-i page d'invitation et règle d'acceptation écrite une seule fois (fonction SQL `agent_invitation_acceptable`, migration 0006) ;
2a-ii enrôlement, avec l'agent et l'audit de l'acceptation créés dans la transaction de `accept` (relecture sécurité de P0-T8c).
Reste de la relecture de sécurité de la PR #31 (points bas, pour P0-T8b) : B2 refuser dès « options » une adresse qui a déjà un agent
(et à la création de l'invitation), avec un message clair ; B3 `residentKey=preferred` (SECURITY.md, décision de Bello) ou autre API de webauthn-rs ;
B4 filtre de journaux `webauthn_rs_core=warn,webauthn_rs=warn` et variante d'erreur de `finish_passkey_registration` journalisée ;
B5 audit et alerte email propres à l'ajout d'une passkey (F-AUTH-6), avec `created_by` dans la ligne d'acceptation ; B6 test fixant l'acteur d'audit
venu de l'état serveur (M4 de la PR #18) ; B7 « une seule instance en P0 » dans OPERATIONS (état d'enrôlement en mémoire) ;
B8 corps JSON limité à 64 Kio sur ces routes, message 503 traduit, `rp_name` en configuration, délai navigateur plus court que celui du serveur.
Préalable à toute route qui **crée** une invitation (P0-T8c, administration) : jeton de capacité `CanInviteAgent` (P0-T4, admin seulement),
ré-authentification par passkey pour inviter un admin, audit dans la même transaction que la création et que l'acceptation (relecture sécurité de la partie 1, M3) ;
révocation explicite d'une invitation en attente (celles d'un admin désactivé le sont déjà, test `ac_p0_t8a_invitation_refused_when_creator_disabled`).
Création du `Principal` (relecture de sécurité de la PR #26, H1) : dans une petite crate dédiée `authn` (ou un module isolé), seule exception à `disallowed-methods`
déclarée dans son `Cargo.toml` et ajoutée à `ALLOWED_PRODUCTION_FILES` ; l'état du compte (`disabled_at`) est passé à `Principal::new`, jamais supposé actif.
Tests d'abord : AC-AUTH-1 à AC-AUTH-5, `ac_p0_t8b_csrf_token_bound_to_session`, `ac_p0_t8b_csrf_key_rotation_keeps_open_forms` (E2E Playwright **Chromium** avec authentificateur virtuel + tests unitaires avec horloge simulée).

**[x] P0-T8c — Création du premier admin** (PR #24)
Commande en ligne `app bootstrap-admin --email …` : ne fonctionne que si **aucun** agent n'existe, crée une invitation admin (48 h) et affiche le lien une seule fois ; inscrite à l'audit.
Invitation sans créateur (migration 0005 : `created_by` facultatif, seulement pour le rôle admin), acceptée tant qu'aucun agent n'existe ; acceptations sérialisées par un verrou consultatif jusqu'à la fin de la transaction qui crée l'agent.
Tests d'abord : `ac_p0_t8c_bootstrap_only_when_empty` (refus dès qu'un agent existe), `ac_p0_t8c_bootstrap_audited`, `ac_p0_t8c_bootstrap_invitation_accepted_only_while_no_agent`, `ac_p0_t8c_bootstrap_accepts_serialised`, `ac_p0_t8c_bootstrap_single_admin_under_repeatable_read`, `ac_p0_t8c_command_line`.

**[x] P0-T9a — Image Docker** (PR #23, PR #28)
Ajout du 8 déc. 2026 (accord du propriétaire) : `.github/workflows/veille.yml`, veille quotidienne en lecture seule (RustSec, Trivy sur l'image publiée, les images tierces et les paquets npm), et inventaire des actifs dans OPERATIONS §5. Test : `ac_p0_t9a_daily_watch_read_only`.
`Dockerfile` multi-étapes (image finale distroless ou slim, non-root ; dépendance OpenSSL de `webauthn-rs` à intégrer), CI : build, SBOM (CycloneDX), Trivy, signature cosign, push GHCR.
Tests d'abord : `ac_p0_t9a_image_runs_as_non_root`, `ac_p0_t9a_image_under_100mib`.
Découpage (architecte, 2 déc. 2026), en deux PR :
- T9a1 (fait) : `Dockerfile` (distroless `cc-debian13`, utilisateur 65532, binaire `app` seul ; aucun OpenSSL, `webauthn-rs` 0.6.2 étant en Rust pur),
  `.dockerignore` en liste blanche, `just image`, job CI `image` qui construit l'image et lance les deux tests (profil nextest `image`).
- T9a2 (fait) : job CI `publish`, sur push vers main seulement, après tous les autres jobs. Il pousse vers GHCR privé (étiquette = SHA du commit),
  passe Trivy (bloquant sur CRITICAL et HIGH corrigeables), signe avec cosign sans clé par digest, attache le SBOM CycloneDX et la provenance de build.
  Décision du propriétaire (2 déc. 2026) : GHCR privé et cosign, nom du dépôt accepté dans le journal public Sigstore.
  Tests : `ac_p0_t9a_actions_pinned_by_sha`, `ac_p0_t9a_publish_only_on_main_by_digest`.
  Ajout du 7 déc. 2026 (veille de décembre, choix du propriétaire : garder les SHA plutôt que le fichier `actions.lock` de GitHub, dont l'outil remplace les SHA par des étiquettes) : la CI lance `just actions-origin`, qui vérifie par `git ls-remote` que chaque SHA épinglé est le commit de la version en commentaire dans le dépôt officiel de l'action (un SHA de fork est refusé). Toute autre écriture d'une ligne `uses` est refusée. Tests : `ac_p0_t9a_actions_origin_checked`, `ac_p0_t9a_actions_origin_rejects_odd_uses`.

**[x] P0-T9b — Staging et déploiement** (PR #35, PR #36, PR #37)
`deploy/staging/compose.yaml` (caddy, app, postgres), Caddyfile, script `deploy.sh` (vérification de signature, migrate, up, tests de fumée, retour arrière).
Tests d'abord : `ac_p0_t9b_readyz_after_boot` (test de conteneur), `ac_p0_t9b_deploy_refuses_unsigned_image`.
Amorçage (relecture de sécurité de la PR #17) : les migrations qui créent des rôles ou donnent un objet à `audit_owner` ou `audit_writer` (0001, 0003) s'exécutent **une seule fois en superutilisateur** ; toutes les autres en `migrator`.
`migrator` garde TEMPORARY s'il possède la base (ACL du propriétaire) : sans gravité (`pg_temp` est en dernier dans le `search_path` des fonctions), mais à vérifier.
Base en production (relecture sécurité de P0-T8c) : l'application se connecte en `app_rw` (jamais en superutilisateur) ;
procédure écrite pour un lien de `bootstrap-admin` perdu avant usage (supprimer l'invitation sans créateur en attente, puis relancer la commande).
Notes de relecture (ARCHITECTE §8) : base créée avec `OWNER migrator` et la collation intégrée (ADR 0013) ; migrations exécutées en tant que `migrator` ;
l'application se connecte en `app_rw` et refuse de démarrer si son rôle est superutilisateur ou propriétaire des tables ; `deploy/dev/compose.yaml`
(authentification `trust`) interdit sur le VPS ; dans le conteneur, écoute sur `0.0.0.0` uniquement derrière Caddy.
Règle du propriétaire (2 déc. 2026), qui remplace « TLS vers PostgreSQL » : **aucune connexion à PostgreSQL ne passe en clair sur un réseau**.
Même machine : socket Unix uniquement, PostgreSQL sans port TCP (`listen_addresses` vide), dossier du socket monté seulement dans `app` et `postgres` (0770) ;
base sur une autre machine : TLS `verify-full` obligatoire. Toujours `scram-sha-256` sur le socket, jamais `trust` en staging ni en production.
Découpage (plan validé le 2 déc. 2026), en trois PR :
- T9b1 : `app migrate` (en `migrator`) et `app migrate --bootstrap <superutilisateur>` (0001 et 0003 seulement, table de suivi donnée à `migrator`),
  qui vérifient d'abord la base (`OWNER migrator`, collation `PG_UNICODE_FAST`) ; refus de démarrer en superutilisateur ou propriétaire, rôle revérifié à chaque nouvelle connexion du pool ;
  `/readyz` vérifie la base et le rôle (503 sinon) ; `public_origin` en `https` hors machine locale ; `database_url` en socket Unix ou boucle locale seulement
  (une base distante est refusée tant que sqlx n'a pas la TLS).
  Tests : `ac_p0_t9b_migrate_requires_bootstrap_for_role_migrations`, `ac_p0_t9b_migrate_checks_collation_and_owner`, `ac_p0_t9b_app_refuses_superuser_or_owner`, `ac_p0_t9b_app_pool_refuses_wrong_role`,
  `ac_p0_t9b_readyz_fails_without_database`, `ac_p0_t9b_readyz_ok_only_for_app_role`, `ac_p0_t9b_public_origin_https_outside_localhost`,
  `ac_p0_t9b_migrate_command_line`, `ac_p0_t9b_database_url_never_cleartext_over_network`.
- T9b1 fait (PR #35), T9b2 fait (PR #36).
- T9b2 : `deploy/staging/` (compose, Caddyfile, `pg_hba.conf`, initialisation de PostgreSQL, `config.toml`). PostgreSQL en `network_mode: none`,
  socket dans un tmpfs 0770 (utilisateur et groupe postgres) partagé avec les seuls conteneurs de l'image de l'application (`app`, et les commandes
  ponctuelles `migrate` et `bootstrap`, chacune avec son seul secret) ; Caddy sans journal d'accès et en-têtes de sécurité seulement s'ils manquent.
  Tests : `ac_p0_t9b_staging_postgres_socket_only`, `ac_p0_t9b_staging_socket_volume_restricted`, `ac_p0_t9b_staging_containers_hardened`,
  `ac_p0_t9b_caddy_logs_without_ip`, `ac_p0_t9b_caddy_fallback_headers_match_app`, `ac_p0_t9b_staging_config_valid`, `ac_p0_t9b_readyz_after_boot` (pile complète).
- T9b3 : `deploy/staging/deploy.sh` (digest seulement ; cosign `verify` et `verify-attestation --type cyclonedx` avec l'identité exacte du workflow
  avant toute commande Docker ; pull, migrate, up, tests de fumée par le Caddy local ; retour au digest précédent, noté seulement après succès).
  Tests (outils simulés, sans réseau) : `ac_p0_t9b_deploy_refuses_unsigned_image`, `ac_p0_t9b_deploy_records_digest_after_smoke`,
  `ac_p0_t9b_deploy_rolls_back_on_failed_smoke`. Procédures d'OPERATIONS §2 : mise en place du serveur, paquet GHCR privé, lien `bootstrap-admin` perdu,
  compose de dev interdit sur un serveur.


**[~] P0-T9c — Exploitation du staging** (T9c1 : journaux et sauvegarde ; [~] T9c2 : scripts d'installation du serveur aux noms de ce dépôt)
Suites de la première mise en service (4 déc. 2026, OPERATIONS §2) : le staging n'avait ni sauvegarde ni rotation des journaux.
T9c1 : `x-logging` dans `compose.yaml` (5 fichiers de 10 Mio au plus par conteneur) ; `deploy/staging/backup.sh` (export `pg_dump` fait dans le conteneur PostgreSQL,
vérifié par `pg_restore --list`, 0600 dans un dossier 0700, 14 sauvegardes gardées, aucun fichier partiel en cas d'échec) lancé chaque nuit par `waqf-backup.timer`.
La copie hors serveur chiffrée (OPERATIONS §3) reste une décision du propriétaire : stockage payant.
Tests : `ac_p0_t9c_staging_logs_rotated`, `ac_p0_t9c_backup_writes_checked_dump_private`, `ac_p0_t9c_backup_failure_keeps_old_and_leaves_nothing`,
`ac_p0_t9c_backup_keeps_last_14`, `ac_p0_t9c_backup_timer_daily_as_deploy`.
T9c2 (demandes de l'architecte incluses : unités systemd durcies, `NoNewPrivileges`, `ProtectSystem=strict`, `PrivateTmp`, et alerte si la dernière sauvegarde a plus de 36 h par `backup.sh --check` et `waqf-backup-check.timer`) : `deploy/staging/setup-server.sh` (SSH par clé, pare-feu 22/80/443, Docker, cosign, utilisateur `deploy`, groupe `waqf-secrets` au GID 10999, secrets, sauvegarde nocturne ;
contournement du 403 IPv6 de Sigstore seulement s'il est constaté) et `first-deploy.sh` (signature vérifiée avant toute commande Docker, `staging.env`, `config.local.toml`, bootstrap, `deploy.sh`).
Tests : `ac_p0_t9c_scripts_parse_and_use_waqf_names`, `ac_p0_t9c_setup_server_hardening`, `ac_p0_t9c_first_deploy_verifies_before_docker`, `ac_p0_t9c_first_deploy_refuses_tag_or_bad_domain`, `ac_p0_t9c_backup_check_alerts_after_36h`, `ac_p0_t9c_backup_units_sandboxed`.
T9c3 (5-6 déc. 2026) : exception Trivy **datée** (accord de Bello) pour CVE-2026-107494 et CVE-2026-124709 (QUIC d'OpenSSL, libssl3t64 3.5.9 de l'image de base), posée par la PR #29 pour débloquer la publication,
puis **retirée** : le digest distroless `cc-debian13:nonroot` passe à `46bae195…47ea` (libssl3t64 3.5.10, correctif) ; plus aucun fichier d'exceptions, le scan reste bloquant sur CRITICAL et HIGH corrigeables.
Test : `ac_p0_t9c_trivy_no_exception_left`.
T9c4 (8 déc. 2026, accord de Bello « sortie limitée au courrier ») : la pile de staging ne pouvait joindre aucun serveur de courrier (réseau `internal` seul). Réseau `mail` (pont `waqf-mail`) pour `app` seul,
filtré sur l'hôte par `deploy/staging/waqf-egress.sh` et `waqf-egress.service` (ports 465, 587, 993 et DNS ; le reste jeté ; exigé avant Docker ; `deploy.sh` refuse sans lui) ; secrets `reply_key` et `mailbox-support` pour `app` seul.
Tests : `ac_p0_t9c_mail_network_for_app_only`, `ac_p0_t9c_egress_filter_allows_mail_ports_only`, `ac_p0_t9c_egress_filter_fails_closed`, `ac_p0_t9c_deploy_refuses_without_egress_filter`, `ac_p0_t9c_mail_secrets_for_app_only`.

**[x] Relecture de sécurité de la phase P0** (3 déc. 2026, rapport dans `/mnt/project-files/p0-fin/`) : corrections en PR #53, PR #54, PR #55, PR #56 ; B4 et B5 (CI) attendent l'accord du propriétaire.
---

## P1 — Email et inbox : le MVP (≈ 22 sessions)

**P1-T1 — Port de réception et adaptateur IMAP** — découpée en trois (décision de l'architecte, 4 déc. 2026 : plan dans `/mnt/project-files/p1/`).
Ouverture et spam à la réception (F-MAIL-IN-1, relecture de sécurité de la PR #26, B3) : capacité système explicite exigée par `Command::Open` et par un spam système, au lieu d'une commande sans jeton.
**[x] P1-T1a** (sans nouvelle dépendance), livrée en deux PR pour la taille (environ 600 lignes de production en une seule).
Partie 1 (PR #58) : capacité système `CanIngest` (constructeur `for_reception_job` dans `disallowed-methods`, comme pour `Principal`) exigée par `Command::Open`
et par `Command::MarkSpamBySystem` ;
`SecretName` (`domain::mailbox`, toujours `mailbox-…` pour ne jamais désigner un secret du serveur, puis jamais de point : ni `.`, ni `..`) et `SecretRef` (crate `mail` : fichier ordinaire, même `dev`/`ino` par chemin et par fstat,
droits « autres » nuls, 1 octet à `SECRET_FILE_MAX_BYTES`, lecture bornée ; `Secret` sans `Clone`, `Display` ni `Serialize`, `Debug` masqué ; pas de repli sur une variable d'environnement) ;
migration `0012_mailboxes.sql` : CHECK de `secret_ref` identique à `SecretName` (l'ancien acceptait `..`, donc le dossier parent de `$CREDENTIALS_DIRECTORY`), colonne `imap_auth` (`password`, `xoauth2`),
curseurs complets ou absents sur 32 bits, `junk_folder` borné sans caractère de contrôle, `app_rw` sans droit de changer l'identifiant ni l'adresse d'une boîte ni de poser un curseur à la création.
Tests : `ac_p1_t1_open_requires_ingest_capability`, `ac_p1_t1_ingest_capability_refused_by_clippy`, `ac_p1_t1_ingest_capability_only_in_authz`, `ac_p1_t1_open_recorded_as_system`,
`ac_p1_t1_system_spam_recorded_as_system`, `ac_p1_t1_secret_name_rejects_traversal`, `ac_p1_t1_secret_name_never_server_secret`, `ac_p1_t1_secret_name_matches_database`,
`ac_p1_t1_secret_ref_*`, `ac_p1_t1_secret_never_printed`, `ac_p1_t1_mailbox_cursor_checks`, `ac_p1_t1_mailbox_app_rw_privileges`.
Partie 2 : types de relève (`domain::mailbox` : dossier, UID, UIDVALIDITY, curseur, lot borné à `INGEST_BATCH_MAX_MESSAGES` = 20 et `INGEST_BATCH_MAX_BYTES` = 32 Mio, `Message` trop gros changé en `TooLarge`) ;
port `InboundMailSource` (`fetch` sans `\Seen`, lecture réelle bornée même si le serveur ment sur la taille, `mark_seen` après COMMIT, `wait_for_new`) ; `MemorySource` (crate `mail`, jamais construite par `app`).
Tests : contrat de la source sur `MemorySource` (`ac_p1_t1_fetch_never_marks_seen`, `ac_p1_t1_resume_from_cursor`, `ac_p1_t1_uid_validity_change_refetches_all`,
`ac_p1_t1_junk_folder_fetched`, `ac_p1_t1_fetch_batch_bounded*`, `ac_p1_t1_oversized_never_loaded`).
**[x] P1-T1b** (PR #63, ADR 0015) : `ImapIdleSource` (`async-imap`, TLS implicite rustls avec les autorités du système, LOGIN, IDLE + repli en scrutation toutes les 60 s,
reprise `UIDVALIDITY`/`last_uid`, délai sur chaque commande) ; garde de lecture sous la connexion (littéral annoncé au-delà de 25 Mio ou lecture au-delà
de 25 Mio + 64 Kio par commande : coupure, `TooLarge`) ; relève du **dossier de réception et du dossier des indésirables** ; `deploy/dev/compose.mail.yaml`
(Dovecot 2.4.4, autorité de test générée par `just mail-up`) ; le contrat de T1a rejoué sur Dovecot (`just mail-test`, job CI `image`).
Tests : `ac_p1_t1_imap_*`, `ac_p1_t1_junk_folder_ingested`, `ac_p1_t1_resume_after_restart_no_loss`. XOAUTH2 : tâche séparée, seulement si la boîte de l'association l'exige.
**[x] P1-T1d** : dans `app`, `jobs::reception::ingest_all` lance `run` (`ImapIdleSource`, `FsBlobStore`) pour chaque boîte activée au secret
vérifié, arrêt propre (`INGEST_SHUTDOWN_GRACE`) ; verrou revérifié à chaque cycle et démarrage refusé pour des boîtes invalides (relecture de #62).
Volume `blob_dir` du staging : avec la première vraie boîte. Test : `ac_p1_t1_ingests_only_checked_mailboxes`.
Note (relecture de #63, avant de brancher une vraie boîte) : `UID FETCH first:* (UID RFC822.SIZE)` dépasse le budget de la garde au-delà d'environ
500 000 emails à relever (première relève d'une grosse boîte, UIDVALIDITY changée) ; découper la liste (fenêtres d'UID bornées par `UIDNEXT`, ou
`UID SEARCH` puis `UID FETCH` des seuls UID du lot), sans boucler sur une plage d'UID creuse. **Fait le 7 déc. 2026** : fenêtre de `IMAP_UID_WINDOW` UID, puis `UID SEARCH` si elle est vide (`ac_p1_t1_imap_fetch_crosses_uid_gap`).
**P1-T1c** (fondue dans P1-T2 par défaut, décision de l'architecte) : `store::mailboxes` (lecture typée, curseurs), `SecretRef::check` de chaque boîte au démarrage de `app`, boucle relever → COMMIT → `\Seen`,
exception `disallowed-methods` relue pour la crate du job de réception. Tests : `ac_p1_t2_seen_only_after_commit`, AC-MAIL-IN-6 (indésirables, Dovecot).

**[x] P1-T2 — Stockage brut, bornes, idempotence** (avec P1-T1c ; plan validé par l'architecte le 4 déc. 2026, en deux parties)
`BlobStore` (FS local en dev, S3 en prod), étapes 1 et 2 d'EMAIL §2. Un email rejeté n'a pas de conversation : `MessageRejected` devient une ligne `rejected`
du registre de réception `inbound_emails`. Idempotence par le SHA-256 du brut ; par le `Message-ID` en P1-T3, avec les bornes MIME (après l'ADR 0015).
**[x] P1-T2a** (PR #60) : port `BlobStore` et `FsBlobStore` (rangement par empreinte, écriture atomique et durable, 0700/0600, dossier ouvert aux « autres » refusé) ;
`check_raw_email` (25 Mio, en-têtes ≤ 1 Mio, lecture bornée) ; migration 0013 (registre sans donnée personnelle, `app_rw` inscrit sans modifier ni supprimer) ;
`store::inbound::record_batch` (une transaction, boîte verrouillée, curseur qui ne recule jamais).
Tests : `ac_p1_t2_blob_*`, `ac_p1_t2_headers_over_1mib_rejected`, `prop_raw_email_bounds_never_panic_and_bounded_read`, `ac_p1_t2_inbound_*`,
`ac_p1_t2_record_batch_atomic`, `ac_p1_t2_same_raw_recorded_once`, `ac_p1_t2_uid_validity_change_resets_cursor`, `ac_p1_t2_cursor_never_moves_backwards`.
**[x] P1-T2b** (PR #62) : boucle de relève `jobs::reception` (relever → bornes → blob → COMMIT → `\Seen` des stockés ; rejetés laissés non lus, sans réponse automatique ;
une seule relève par boîte, verrou consultatif PostgreSQL ;
au moins 5 s entre deux relèves, attente croissante bornée en cas d'erreur) ; `store::mailboxes::enabled` (lecture typée, nombre borné) ; clé `blob_dir`
et contrôle des secrets des boîtes activées au démarrage d'`app`.
Tests d'abord : `prop_ingest_idempotent`, AC-MAIL-IN-2 (parallèle), AC-MAIL-IN-4 (30 Mio), `ac_p1_t2_seen_only_after_commit`, `ac_p1_t2_poll_interval_respected`,
`ac_p1_t2_startup_refuses_missing_mailbox_secret`, `ac_p1_t2_enabled_mailboxes_typed`, `ac_p1_t2_single_ingest_per_mailbox`, `ac_p1_t2_backoff_bounded`.

**[x] P1-T3 — Parsing et authentification** (plan validé le 4 déc. : décisions D1 à D5, voir SPEC F-MAIL-IN-3 et 7, EMAIL §2)
**[x] P1-T3a** : `domain::auth`, analyseur pur de l'`Authentication-Results` du seul serveur de confiance de la boîte (premier en partant du haut,
réglage `authserv_id`, migration 0014, sans `mail-auth`, ADR 0015) ; sans en-tête de confiance : « inconnu » ; `suspicious` (domaine protégé sans DMARC pass).
Tests : `ac_p1_t3_auth_results_*`, `ac_p1_t3_forged_header_ignored`, `ac_p1_t3_dmarc_fail_own_domain_marked_suspicious`, propriétés `prop_auth_results_*`.
**[x] P1-T3b** : `mail::parse`, `mail-parser` (profondeur 20, parties 200 → refusé), jeux de caractères, `ParsedEmail` typé et borné, clé d'idempotence (D1), 12 `.eml` synthétiques.
Tests : AC-MAIL-IN-5 (Windows-1256), `ac_p1_t3_mime_*_refused`, `ac_p1_t3_message_id_key_stable`, `ac_p1_t3_corpus_snapshots`, `prop_parse_never_panics_and_bounded`.
**[x] P1-T3c** : corpus porté à 30 `.eml` synthétiques (auto-réponses en trois langues, DSN, liste, indésirable, HTML seul, pièces jointes, arabe, Windows-1252, ISO-8859-15, Message-ID en double ou vide, From sans domaine ou multiple, DMARC pass), snapshots dans `ac_p1_t3_corpus_snapshots`. La cible `cargo-fuzz` vient en P2-T3.

**[x] P1-T4 — Classification** (plan validé le 4 déc. : décisions D1 à D7, voir EMAIL §2 étape 5)
**[x] P1-T4a** : `domain::classify`, une catégorie par email (boucle, bounce, accusé de lecture, auto-réponse par en-tête, masse, spam du fournisseur,
auto-réponse par le sujet, humain) et ses effets automatiques ; aucune heuristique de contenu ; le décompte « 20 par heure » est calculé par P1-T5.
Tests : AC-MAIL-IN-3, `ac_p1_t4_*`, corpus (catégorie attendue = 100 %, `expected-category.txt`), propriétés `prop_classify_*`, `prop_auto_ack_only_for_human`.
**[x] P1-T4b** : nom affiché qui imite une boîte protégée depuis un domaine extérieur (suspect), raisons de suspicion, détails des DSN (Action,
destinataires en échec, Message-ID d'origine) ; une adresse ne sera marquée en échec que si le DSN cite un Message-ID que nous avons envoyé.
Tests : `ac_p1_t4_display_name_*`, `ac_p1_t4_dsn_*`, `prop_suspicion_reasons_unique_and_bounded`.

**[x] P1-T5 — Threading et adresse de réponse signée** (plan validé le 4 déc. : D1 à D8, D6 durci, voir EMAIL §3)
**[x] P1-T5a** : `domain::reply_token` (MAC par le port `ReplySigner`, deux clés pendant une rotation) et `domain::threading::resolve_thread`, purs ;
un Message-ID sans jeton n'attache que l'email du contact du fil. Tests : `ac_p1_t5_*` du domaine, `prop_reply_token_roundtrip`,
`prop_thread_resolution_deterministic`, preuves K6 et K7.
**[x] P1-T5b** : migration 0015 (`email_meta`, `inbound_outcomes` : l'issue s'ajoute au registre, qui reste immuable), `store::ingest`
(emails en attente, `commit_inbound` en une transaction ; conversation ouverte ou changée seulement par `decide`, avec `Command::ReceiveMessage`).
Tests (dans `testkit`, seul à pouvoir créer `CanIngest` pour un test) : `ac_p1_t5_commit_is_atomic`, `ac_p1_t5_same_key_twice_one_message`,
`ac_p1_t5_duplicate_kept_not_dropped`, `ac_p1_t5_email_meta_checks`, `ac_p1_t5_effects_applied_by_decide`.
**[x] P1-T5c1** : worker des emails stockés (`jobs::processing`, parse, classify, resolve, commit), lectures `thread_index` et
`recent_from_sender` (bornées), lots de 50, 3 essais puis `failed`, panne de base ou de disque sans essai compté ; branché dans `app`.
Exception accordée par Bello le 4 déc. : seul `crates/jobs/src/processing.rs` crée `CanIngest` (`crates/jobs/clippy.toml`, qui garde
`Principal::new` interdit ; garde textuelle `ac_p1_t5_ingest_guard_refuses_other_jobs_files`). Seules les boîtes actives sont lues
(`ac_p1_t5_disabled_mailbox_never_blocks_others`). Contact : un `From` égal au contact vaut `Mismatch` si DMARC donne fail ou permerror.
Clé d'idempotence avec la classe d'authentification (D7). Tests : `ac_p1_t5_refused_email_recorded`, `ac_p1_t5_loop_rate_counted`,
`ac_p1_t5_junk_reply_enters_conversation_without_spam`, `ac_p1_t5_autoreply_on_pending_end_to_end`, `ac_p1_t5_failed_after_attempts`,
`ac_p1_t5_worker_runs_until_stop`.
**[x] P1-T5c2a** : signeur HMAC (`mail::reply`), secrets `reply_key` et `reply_key_previous` (lus comme ceux des boîtes, 64 caractères
hexadécimaux, la précédente ne fait que vérifier), jeton lu par le worker pour une boîte à `plus_addressing` (`Delivered-To`, puis `To`, puis `Cc`,
50 adresses au plus ; deux jetons valides différents ignorés avec alerte ; MAC faux seulement compté) ; démarrage refusé pour une boîte
à `plus_addressing` sans `reply_key`. **[x] P1-T5c2b** : corpus des fils `fixtures/mail/threads/` (13 scénarios synthétiques rejoués par le vrai worker, juste à 100 %,
`ac_p1_t5_corpus_threads`).
Règle D1 : une clé d'idempotence déjà vue avec un brut différent n'est jamais écartée en silence : statut `duplicate` au registre, brut gardé ;
si la première copie n'avait pas DMARC pass et la seconde l'a, la seconde est ingérée (sinon un faux `From` ferait écarter le vrai email).
`ReplyToken` (HMAC, base32), `resolve_thread()` pur (EMAIL §3), création ou rattachement, `sender_mismatch`, conversation `Closed` ⇒ nouvelle liée.
Tests d'abord : `prop_reply_token_roundtrip`, `prop_thread_resolution_deterministic`, preuves **K6, K7**, `ac_p1_t5_reply_to_closed_creates_new`, corpus (fils = 100 %).

**[ ] P1-T6 — Texte nouveau et HTML sûr** · **[x] P1-T6a — Texte nouveau** · **[x] P1-T6b — Nettoyage HTML** · **[x] P1-T6c — Iframe isolée** · **[ ] P1-T6d — Proxy d'images** (reportée après P1-T11 : plus grande surface SSRF, dépendance directe en plus ; plan gardé dans les fichiers du projet)
Plan validé le 4 déc. (D1 à D7) : HTML nettoyé à la réception puis à l'affichage ; iframe `src` vers `/c/WS-n/m/{id}/html` (CSP propre avec `sandbox`,
session obligatoire, message vérifié dans la conversation) ; images distantes toujours retirées, proxy en P1-T6d (relecture SSRF) ;
`cid:` affichés seulement en P1-T7, après analyse. P1-T6a : `domain::quote::new_text`, pur ; corpus synthétique `fixtures/mail/quotes/` (entrée et sortie attendue).
P1-T6b : `mail::html::sanitize` (ammonia, liste blanche stricte, contrôles bidirectionnels retirés, 512 Kio et 20 000 balises au plus),
`CleanHtml` ; à la réception, `body_new_text` (si différent du corps) et `body_html_clean` sont écrits. Signature `-- ` coupée seulement
si elle tient en 10 lignes (`SIGNATURE_MAX_LINES`). Corpus piégé `fixtures/mail/html/` (15 familles, sortie attendue `*.clean.html`).
P1-T6c : `GET /c/WS-n/m/{id}/html` renettoie le HTML stocké et l'envoie avec sa propre CSP (`default-src 'none'`, `sandbox`,
`frame-ancestors 'self'`), `no-store` et `no-referrer` ; la page montre le texte nouveau (« Afficher tout » pour le corps complet) et
l'iframe `sandbox` sans `allow-scripts` ni `allow-same-origin`, repliée par défaut ; `unicode-bidi` retiré des styles admis.
Le bandeau « N images distantes bloquées » attend P1-T6d (le nombre n'est pas encore stocké).
Extraction (EMAIL §5), `ammonia` (liste blanche), rendu en `iframe sandbox` servie par sa propre route (plan D3), proxy d'images ; cibles de fuzzing (parseur, nettoyeur).
Tests d'abord : snapshots par client mail, `ac_p1_t6_script_never_executes` (Playwright : `<script>`, `onerror`, `javascript:`, SVG), corpus (texte nouveau attendu).

**[x] P1-T8d — Socle ergonomique** (ajoutée le 7 déc. 2026 après l'audit : l'interface n'a aucun CSS et ne tient pas 100 demandes par jour). Un fichier `waqf.css` unique (propriétés logiques, RTL, hachage SRI comme les scripts), ligne d'inbox entièrement cliquable avec aperçu, priorité et pastille de non-lu, vues avec compteurs, filtres (F-INBOX-2), mise en page en cartes sous 600 px, bandeaux d'avertissement colorés avec icône (chaque marque dans son propre badge lisible par les lecteurs d'écran), `<title>` par page, lien d'évitement, date et adresse en `dir="ltr"`, raccourcis `j/k/e/r` (F-INBOX-4), compte à rebours de l'annulation annoncé (`aria-live`). Écran en quatre zones (maquette validée par le propriétaire le 7 déc. 2026, organisation inspirée des outils du marché) : vues, liste, conversation, détails. Règles de l'interface : `docs/DESIGN.md`. Palette de commandes Ctrl K livrée (vues et actions de la page ; les macros y entreront avec P1-T12 et les étiquettes avec P1-T11b2). Reste à faire : onglet Note interne (P1-T10), étiquettes dans le panneau (P1-T11b2), version mobile soignée. À découper en deux PR au plus de 400 lignes. Tests d'abord : AC-INBOX-2 (axe, WCAG 2.2 AA), `ac_p1_t8d_row_fully_clickable`, `ac_p1_t8d_shortcuts_do_not_fire_in_inputs`.

**[ ] P1-T8e — Habillage « Manuscrit »** (ajoutée le 8 déc. 2026 : design validé par le propriétaire sur maquette, règles dans `docs/DESIGN.md`). Aucun changement de comportement, de CSP ni de données. Découpage en PR d'au plus 400 lignes de production, chacune avec ses tests d'abord et des captures réelles (clair, sombre, français, arabe) : **[x] T8e1** couleurs et police IBM Plex servie par l'application ; **[x] T8e2** zones en panneaux arrondis, en-têtes fins, icônes au trait avec nom accessible ; **[x] T8e3** liste, conversation et ornements géométriques ; **[ ] T8e4** panneau de détails en blocs repliables ; **[ ] T8e5** zones réglables à la souris et au clavier, réglages gardés par agent ; **[ ] T8e6** écrans annexes (connexion, clés d'accès, étiquettes). Tests d'abord : `ac_p1_t8e_fonts_served_with_fixed_hash`, `ac_p1_t8e_fonts_stylesheet_only_local_urls`, `ac_p1_t8e_plex_applied_without_external_request`, `ac_p1_t8e_icon_sprite_served_and_complete`, `ac_p1_t8e_icon_buttons_have_names`, `ac_p1_t8e_targets_at_least_24px`, `ac_p1_t8e_row_states_have_text`, `ac_p1_t8e_day_separators`, `ac_p1_t8e_ornaments_are_decorative`, puis ceux de chaque partie ; AC-INBOX-2 (axe) reste vert à chaque PR.

*Partie 1 livrée le 7 déc. 2026 (socle visuel)* : `waqf.css` (SRI, propriétés logiques, thèmes clair et sombre), `<title>` par page, lien d'évitement, inbox en liste à ligne cliquable en entier avec aperçu, priorité et « réponse attendue », badges séparés, dates et adresses en `dir="ltr"`, cartes sous 600 px, axe WCAG 2.2 AA en clair et en sombre. « Réponse attendue » = conversation ouverte dont le dernier message (reçu, ou réponse publique en file ou envoyée) vient du contact : une réponse annulée ou en échec ne compte pas, car il n'existe pas d'état lu/non lu par agent.

*Partie 2 livrée le 7 déc. 2026* : compteurs des vues (une requête, aucun pour Résolues ni Spam, « 999+ » au-delà de 999), raccourcis `j/k/r/a/e/?` désactivables (aide en dialogue natif, bouton visible, WCAG 2.1.4), compte à rebours de l'annulation annoncé (valeur masquée aux lecteurs d'écran, expiration dite dans une zone `role="status"`).

**Décision** : Les filtres de F-INBOX-2 sont reportés : filtre par tag et par agent avec P1-T11b2 (interface des tags), filtres par langue, produit, thème et canal quand ces champs seront remplis (classement, widget). Aujourd'hui ces colonnes sont vides : un filtre ne servirait à rien. Le raccourci `n` (note) vient avec P1-T10.

**[ ] P1-T7 — Pièces jointes** (découpage : T7a partie 1 faite, #64 ; **T7a partie 2 faite** : migration 0022, rangement à la réception, purge à 90 jours, tests `ac_p1_t7a_*` ; **T7b1 faite** (crate `render` : images, fonction pure) ; **T7b2a faite** (service `render` isolé, dossier d'échange) ; **T7b2b faite** (job `jobs::render`, migration 0023, purge de la copie) ; reste : T7b3 PDF, antivirus, T7c voir et télécharger avec la mention « pièce jointe expirée » dans l'écran, T7d joindre à une réponse)
Détection de type par signature, nom nettoyé, `ClamdScanner` (INSTREAM), quarantaine, URL signée de 5 min sur le domaine `files.`.
Tests d'abord : EICAR ⇒ `infected` et non téléchargeable, `ac_p1_t7_clamd_down_fails_closed`, `ac_p1_t7_signed_url_expires`.

**[x] P1-T8a — Liste de l'inbox** · **[x] P1-T8b — Page conversation** · **[ ] P1-T8c — Temps réel (LISTEN/NOTIFY → SSE)**
P1-T8a (plan validé le 4 déc. : D1 à D6) : `GET /inbox?view=…&after=WS-n`, en lecture seule. Vues de F-INBOX-1 sauf *En retard (SLA)* (P1-T12).
Toute l'équipe voit toutes les demandes (décision du 9 déc. 2026 : plus de vue *Sensibles*). Sujet, nom et adresse sont affichés sans contrôle bidirectionnel,
chacun dans un `<bdi>`, et l'adresse est toujours à côté du nom affiché. La pagination par clé `(priorité, updated_at, id)` peut sauter ou répéter
une conversation modifiée entre deux pages : c'est accepté, le temps réel (P1-T8c) rafraîchira la liste.
AC-INBOX-2 : `@axe-core/playwright` 4.14.1
(accord de Bello du 4 déc.), WCAG 2.1 A et AA, inbox et conversation en FR et en AR ; chaque nouvel écran principal s'ajoute à
`ac_p1_t8b_axe_main_screens`. Tests : `ac_p1_t8a_*`.
P1-T8b : `GET /c/WS-n`, en lecture seule et en texte brut (`<pre dir="auto">`, aucun HTML d'email avant P1-T6), 200 derniers messages
(`limits::CONVERSATION_PAGE_MAX_MESSAGES`, le nombre de messages plus anciens est indiqué). Bandeaux : expéditeur différent du contact (avec
l'adresse réelle), raisons de suspicion, venu des indésirables. Tests : `ac_p1_t8b_*`.
Démonstration (D6) : `just demo-seed` remplit la base de dev `waqf` (migrée, sans conversation) de 10 conversations inventées en FR, AR et EN,
domaines `example.*`. Il exige le réglage de session explicite `waqf.demo_seed=on` (posé par la recette via `PGOPTIONS`),
car le staging s'appelle aussi `waqf` ; refusé sans lui et sur toute autre base. Tests :
`ac_p1_t8_demo_seed_refuses_without_explicit_flag`, `ac_p1_t8_demo_seed_refuses_other_database`.
Vues de SPEC F-INBOX-1, filtres, chronologie, fiche contact, raccourcis.
Tests d'abord : AC-INBOX-1 (2 navigateurs), AC-INBOX-2 (axe), `ac_p1_t8_viewer_cannot_see_reply_button`.

**[x] P1-T9a — Réponse publique et outbox** (**[x] T9a1**, **[x] T9a2**) · **[x] P1-T9b — Envoi SMTP et en-têtes** (AC-MAIL-OUT-1 était couvert par `ac_p1_t9b_mail_out_snapshots_fr_ar_en`, mal nommé dans TRACEABILITY ; AC-MAIL-OUT-2 : `ac_p1_t9b_smtp_retry_sends_once`, ajouté le 7 déc. 2026 sur le vrai worker et la vraie base, la crate de simulation n'existant pas encore) (**[x] T9b1**, **[x] T9b2** (T9b2a transport, T9b2b worker), **[x] T9b3** (copie dans « Envoyés », réglée par T9c4b)) · **[x] P1-T9c — Annulation 10 s et résultat inconnu** (PR #24 à #32)
Commande `SendPublicReply` (version attendue), outbox, worker `SKIP LOCKED`, `SmtpSender` (`lettre`), en-têtes EMAIL §4.1, signature par langue, copie dans « Envoyés » selon `sent_copy` (`IMAP APPEND` ou contrôle côté serveur, EMAIL §4.4).
Tests d'abord : AC-MAIL-OUT-1 (snapshots FR/AR/EN), AC-MAIL-OUT-2, preuve **K4**, `prop_single_reply_per_version`, `ac_p1_t9c_status_pending_only_after_send` (le statut ne change pas pendant les 10 s d'annulation), E2E « le client reçoit, répond, même fil » (Stalwart).
Notes de relecture (P0-T5b) : `outbox.last_error` peut contenir l'adresse du destinataire (réponse SMTP) : stocker un code d'erreur catégorisé
(énumération + code SMTP) ou vider `last_error` avec `payload` (30 jours, effacement RGPD et son test), décision à acter dans DATA_MODEL ;
format contraint pour `idempotency_key` (aucune adresse ni `Message-ID`, par exemple `^[a-z_]+:[0-9a-f-]{16,80}$`).
P1-T9a1 (plan validé le 4 déc., avec les ajouts de l'architecte) : `Command::SendPublicReply { cap: CanReply, expected, message }`, refusée sur une
version périmée (K4, `kani_single_reply_per_version`) et en `Spam` ou `Closed` ; événement `PublicReplyQueued`, statut inchangé jusqu'à l'envoi réel.
`ReplyBody` : texte brut, contrôles retirés, 1 à `REPLY_MAX_CHARS` = 20 000 caractères. `store::reply::queue_public_reply` : en une transaction,
décision, outbox `send_email:<message>` (identifiants seulement, `Message-ID <message@reply_domain>` de la boîte) et message `queued` ; refusée
sans boîte (`NoMailbox`) ou sans email du contact qui ne rebondit pas (`NoRecipient`). Migration 0016 : `last_error` remplacé par `send_error`
(code catégorisé), format de clé contraint (préfixe, puis 1 à 3 segments hexadécimaux, pour garder les clés des alertes existantes).
P1-T9a2 : formulaire `POST /c/WS-n/reply` envoyé par htmx (CSRF, `can_reply` sinon 403, absent de la page d'un `viewer`), corps borné par axum
(`REPLY_FORM_MAX_BYTES`, 413 au-delà) et lu avec `url::form_urlencoded` (exactement `version` et `body`, sinon 400). Version périmée ou
conversation fermée : 409, seul le message d'état est remplacé (le brouillon reste). Succès : `HX-Redirect` vers la page, qui montre la
réponse « en file d'envoi », échappée.
P1-T9b (plan validé le 4 déc., trois parties) : T9b1 = règle unique du destinataire (`store::recipient::primary` : première adresse du contact qui
ne rebondit pas ; page, liste et mise en file la suivent, une adresse refusée par `EmailAddress` n'est jamais mise en file, avertissement tant
qu'elle n'est pas `verified`) et `mail::compose` (fonction pure, `lettre` 0.11.24 en `builder` seulement : EMAIL §4.1, `References` bornées à 20,
citation à 2 000 caractères, texte tiers nettoyé, `X-Waqf-Loop` = 16 hexadécimaux d'un HMAC du `Message-ID`, instantanés FR/AR/EN dans
`fixtures/mail/out/`). Licence 0BSD ajoutée à `deny.toml` (accord de Bello, `quoted_printable` tirée par lettre). T9b2, coupé en deux : **T9b2a** = port `OutboundMail` (domaine : `OutgoingMail`, `SendFailure` et son code `send_error`) et `mail::smtp::SmtpSender`
(lettre + rustls/ring ; TLS toujours exigé : 465 = TLS dès la connexion, autre port = STARTTLS obligatoire ; texte en clair seulement vers la boucle
locale, pour les tests ; timeout 30 s ; la coupure après DATA donne `network`, le doublon éventuel est le sujet de T9c) ; **T9b2b** = `store::send` (réservation `FOR UPDATE SKIP LOCKED` avec bail
de 5 min et tentative comptée, sans transaction ouverte pendant l'envoi ; `finish_sent`, `finish_failed` ; `context` relit le message avec la règle du
destinataire de l'écran) et `jobs::outbox::run_once` (composition, envoi, relances 1, 5, 15, 60 min, fin après 5 tentatives, `dead_at` sur 5xx, ligne
perdue après sa dernière tentative = `unknown_result`). Migration 0017 : code `compose_failed`. La page montre « en file », « envoyée » ou « échec de
l'envoi ». Langue par défaut des réponses : `fr` tant que la conversation n'a pas de langue. **T9b3a** (branchement sûr) : `finish_sent` vérifie que la ligne n'est ni
terminée ni annulée ; `jobs::outbox::smtp_opener` n'ouvre que les secrets `mailbox-…` ; boucle du worker dans `app`, éteinte par défaut
(`send_replies = false`, exige `reply_key`). Plan de la suite : `p1/plan-p1-t9c.md` (résultat inconnu jamais relancé automatiquement, décision de
l'architecte du 4 déc. ; passage en « en attente » ; annulation 10 s ; le test TLS se fait sur un SMTP scripté, Dovecot ne parle pas SMTP, et une étape « test d'envoi réel » est prévue à l'activation en staging). **T9c1** (résultat inconnu) : `mail::smtp` pilote la
connexion de lettre étape par étape ; `SendFailure::Unknown` = coupure ou délai après le début du contenu seulement (lettre ne dit pas l'étape : la session suit
elle-même si `DATA` est parti) ; session bornée à 120 s ; jamais relancé, message en échec `unknown_result`, page « résultat inconnu : vérifiez Envoyés » ;
les erreurs « client » de lettre ne sont plus rangées sous `tls`. **T9c2** (renvoi humain) : `POST /c/WS-n/resend` (CSRF, `can_reply` sinon 403), bouton affiché seulement sous un message `unknown_result` ;
`store::reply::resend_unknown` (verrou de la conversation, nouvelle ligne d'outbox `send_email:<message>:<k>` avec la même charge utile donc le même
`Message-ID`, message de nouveau en file, audit `reply.resent` sans contenu, dans la même transaction) ; au plus 3 renvois par message
(`REPLY_RESEND_MAX`). **T9c3** (annulation) : `not_before` = mise en file + 10 s (`REPLY_CANCEL_WINDOW_SECS`) ; `POST /c/WS-n/cancel` (CSRF, `can_reply` sinon 403) ;
`store::reply::cancel_queued` refuse si la ligne est déjà réservée (`attempts = 0`) ou si le délai est passé ; message « annulé », audit `reply.cancelled`.
**T9c4a** (recherche dans « Envoyés ») : port `domain::ports::SentLookup`, `domain::mailbox::SentMessageId` (identifiant reparsé avant toute commande IMAP),
`ImapIdleSource::has_message_id` (`EXAMINE` + `UID SEARCH HEADER Message-ID`, lecture seule), réglage `ImapSettings.sent_folder` ; **T9c4b** (règlement des résultats inconnus) : migration 0018 (`mailboxes.sent_folder`, NULL = contrôle impossible ;
`outbox.settle_checks`), tâche `jobs::outbox::settle_unknown` (3 contrôles à 1, 5 et 15 min, 20 lignes par passage, abandon après un jour ; seul un « trouvé » marque
`sent`, audit `reply.settled_sent` ; erreur ou dossier inconnu = inchangé ; jamais de renvoi automatique), branchée dans `app` avec `send_replies`. **PR 3** (réponse envoyée → « en attente ») : capacité `CanRecordSend` (travailleur d'envoi seulement : `for_send_worker`, `disallowed-methods` et garde textuelle
`crates/jobs/src/outbox.rs`), `Command::RecordPublicReplySent` → événement `PublicReplySent` puis `Pending` (spam ou fermé : le fait seul), appelée par `finish_sent`
et `settle_sent` dans la transaction de `delivery = 'sent'` (idempotent) ; `claim` et `finish_failed` exigent la même capacité ; preuve Kani `kani_pending_only_after_send`.
T9b3 : copie dans « Envoyés » (`sent_copy`).

**[ ] P1-T10 — Notes internes et mentions**
Note (Markdown limité, nettoyé), mentions `@`, notifications aux agents via outbox.
Tests d'abord : `prop_internal_note_never_emailed`, preuve **K2**, `ac_p1_t10_note_absent_from_tracking_page`.

**[~] P1-T11 — Assignation, tags, priorité, statut, présence et collision** (plan : T11-0 ✔ #32, **T11a** statut/assignation/priorité, T11b tags, T11c présence, T11d ✔ collision à l'envoi + E2E)
**T11a** (sans migration) : `domain::conversation::Priority` (quatre valeurs exactes, `parse` strict), `Command::SetPriority` → `Event::PriorityChanged` (même valeur : `NoChange`) ; `Conversation::restore` reçoit la priorité ; `store` lit et écrit `priority` ;
`web::triage` : `POST /c/WS-n/{assign,status,priority}` (champs `version` et `value`, `can_assign` sinon 403, version périmée 409, décision par `decide`, `PgRepo::commit`) ; actions de statut `resolve`, `reopen`, `snooze` (24 h), `unsnooze`, `spam` ;
l'assignation n'accepte que les agents actifs de rôle admin, agent ou kb_editor (`store::agents::assignable`, au plus 200).
**T11b1a** (migration 0019) : tables `tags` et `conversation_tags` (DATA_MODEL), `domain::tag` (`TagSlug`, `TagLabels`, `TagColor`), `Command::Untag` → `Event::Untagged` (absent : `NoChange`), `Conversation::restore` reçoit les tags (au plus 20), `PgRepo` lit et écrit `conversation_tags` (tag archivé ou inconnu : `RepoError::TagUnavailable`, rien n'est écrit). **T11b1b** : `store::tags` (catalogue réservé à `CanAdmin`, audit `tag.created|archived|restored`, au plus 500 tags) et page `/admin/tags` (admin seulement, fr/ar/en). T11b1b est livrée : `store::tags` (création, archivage, restauration, liste) et la page `/admin/tags` (`web::admin_tags`, admin seulement, 404 pour les autres, fr/ar/en). Ensuite **T11b2** : pose et retrait sur la page d'une conversation et filtre de l'inbox (les filtres de F-INBOX-2 sont reportés : filtre par tag et par agent avec T11b2, les autres quand leurs champs seront remplis, voir P1-T8d) ; description d'un tag et « proposer un tag » (SPEC F-COLLAB-3) ne sont pas livrés, à décider avant T11b2. T11b2, partie A livrée : la page d'une demande affiche les étiquettes dans le panneau « Détails » (libellé dans la langue de l'agent), permet d'en poser et d'en retirer (`POST /c/{number}/tag` et `/untag`, 409 si la page est périmée, si l'étiquette est archivée ou inconnue, ou au-delà de 20), en lecture seule pour un `viewer` ; l'accueil d'un agent connecté renvoie vers la boîte. T11b2, partie B livrée : filtre de l'inbox par étiquette (`/inbox?view=…&tag=<identifiant>`, formulaire GET sans script, 404 si l'identifiant est inconnu) et commande « Étiquette » (touche `t`) de la palette ; les étiquettes de la page se lisent sur la connexion de la page. T11b2 est terminée.
Commandes et UI, table `presence`, battements htmx, bandeau « X écrit… », confirmation à l'envoi, avertissement de version périmée avec brouillon conservé.
**T11d** (livrée, sans migration) : collision à l'envoi. Une réponse envoyée sur une version périmée (autre réponse, nouveau message ou modification depuis l'ouverture de la page) est refusée (409, rien n'est écrit) avec « La demande a changé pendant que vous écriviez… » et un bouton « Recharger en gardant ma réponse » : le texte est gardé pour cet onglet seulement (`sessionStorage`), la page à jour se recharge et le texte revient une seule fois dans le champ, avec « Relisez les nouveaux messages avant d'envoyer ». Le champ caché `version` porte `autocomplete="off"` (le navigateur ne remet pas une version périmée au rechargement). La confirmation quand un autre agent écrit (soft-lock `composing`) attend la présence (T11c).
Tests : `ac_p1_t11_concurrent_replies_exactly_one_queued` (deux agents, même version : une seule réponse en file), `ac_p1_t11_concurrent_replies_e2e` (AC-COLLAB-1, navigateur, deux agents).
Tests d'abord : AC-COLLAB-1 (E2E deux agents), `ac_p1_t11_presence_expires_after_30s` (horloge simulée).
Note (P0-T5c) : migration des tables `tags` et `conversation_tags` (DATA_MODEL), lecture des tags dans `PgRepo` (`Conversation::restore`) et écriture de `Command::Tag` (livrées par T11b1a ; le renvoi `Unsupported` a disparu).

**[ ] P1-T12 — Macros et brouillons**
CRUD, variables fermées, choix de langue avec repli, actions ; autosauvegarde des brouillons toutes les 5 s.
**Contrat de la bibliothèque de réponses** (ajouté le 15 déc. 2026 avec la spécification de l'éditeur du bot, ADR 0016, BOT §5) : les macros et les réponses du bot sont une seule bibliothèque (`store::responses`). Elle DOIT fournir : identifiant stable ; portée « publique » ou « réservée aux agents » ; marque « procédure officielle » ; archivage sans suppression ; **révisions immuables par langue** ; pour chaque traduction, la révision du français qu'elle traduit ; liens stockés en parties (hôte de la liste autorisée, chemin) ; texte d'email distinct quand il porte des variables ou une formule de politesse ; responsable transférable et date de dernière vérification ; les règles de liens, de coordonnées et de caractères du bot (BOT §4) appliquées à tout enregistrement, macros comprises. Seuls un `kb_editor` ou un `admin` modifient une réponse publique. Une réponse citée par la version en ligne du bot sert aux macros le texte de cette version jusqu'à la mise en ligne suivante (P5-T3) ; avant P5, toutes les réponses se comportent comme des macros ordinaires.
Tests d'abord : `prop_macro_render_no_placeholders`, `ac_p1_t12_unknown_variable_rejected_on_save`.
Découpage (15 déc. 2026), PR d'au plus 400 lignes de production : **[x] T12a** domaine pur `domain::response` (PR 157) ; **[x] T12b1** stockage à révisions immuables (migration 0037 `responses`, `response_revisions`, `store::responses` : créer avec la première révision française, relire ; audit `response.created`) ; **[ ] T12b2** réviser sur la révision lue (`response.revised`, refus d'une révision périmée, traduction liée à une révision française), archiver, restaurer, transférer le responsable, marquer vérifiée, changer portée et marque, liste des liens autorisés dans la configuration ; **[ ] T12c** écran « Réponses » (liste, création, modification) ; **[ ] T12d** insertion dans le champ de réponse (palette Ctrl K, langue du contact, avertissement de repli) ; **[ ] T12e** actions d'une macro ; **[ ] T12f** brouillons enregistrés toutes les 5 s.
*T12a livrée* : `ResponseText` (texte commun ou texte d'email) applique à l'enregistrement les règles « bien formé » de BOT §4 : 1 200 caractères (texte commun) ou 5 000 (texte d'email) au plus ; aucun caractère de contrôle, de direction, invisible, à usage privé ni sélecteur de variante ; 4 signes diacritiques à la suite au plus ; liens seulement sous la forme `[libellé](https://hôte/chemin)`, 3 au plus, hôte exact et début de chemin pris dans `AllowedLinks` (configuration), chemin limité à `A-Z a-z 0-9 / _ . -` sans segment `.` ni `..`, stockés en parties (repère `[libellé](lien:N)` dans le texte) ; aucune adresse web hors lien (y compris `site:exemple.com`, `exemple.com?x`, extension non latine), aucune arobase, aucune suite de plus de 6 chiffres (tout signe autre qu'une lettre ou un retour à la ligne compte comme séparateur) sur une copie repliée (chiffres de toutes les écritures, signes pleine chasse) ; ces contrôles se font deux fois, chaque variable lue comme un blanc puis comme rien, pour qu'une variable ne puisse pas compléter un lien ou un numéro. Variables fermées seulement dans le texte d'email ; `{{article:<slug>}}` refusée jusqu'à la base d'articles (P4). Limites `RESPONSE_*` de `domain::limits`. Tests : `ac_p1_t12_*` (`crates/domain/tests/response.rs`), `prop_response_text_authored_round_trip`. Reportés pour tenir sous 400 lignes : relecture d'un texte stocké (`from_stored`, erreur typée si un repère ne désigne aucun lien) et titre avec T12b ; rendu des variables (`prop_macro_render_no_placeholders`, valeurs réduites aux lettres, espaces, `-` et apostrophes pour un prénom, rendu relu : seulement les liens de la réponse, aucune adresse nue) et choix de la langue (celle du contact, sinon l'anglais puis le français, signalé) avec T12d.
*T12b1 livrée* : une réponse publique ou « procédure officielle » ne se crée et ne se modifie qu'avec `CanEditKb` ; une réponse réservée aux agents, aussi par son responsable (`CanReply`), qui en est l'auteur à la création. La base garantit déjà qu'une traduction cite une révision existante du français, jamais le français lui-même (clé étrangère et CHECK), et que `app_rw` ne modifie ni ne supprime aucune révision. Relecture : dernière révision de chaque langue, chaque texte revérifié par `ResponseText::from_stored`. Tests : `crates/store/tests/responses.rs`, matrice des droits. Lecture dans un même état de la base (REPEATABLE READ), au plus `RESPONSE_LANGUAGES_MAX` = 30 langues ; liens stockés contrôlés élément par élément (objet `{host, path}` de chaînes) ; ligne mal formée ou titre hors de sa forme admise = `Corrupt`, jamais corrigée.

**[ ] P1-T13 — Répartition des demandes entre agents** (ajoutée le 8 déc. 2026 à la demande de Bello ; une issue GitHub par sous-tâche, avec critères d'acceptation) :
- **T13a** (#56) disponibilité « absent / away » : réutilise la colonne `agents.available` (déjà au schéma, inutilisée), interrupteur, audit.
- **T13b** (#57) langues parlées par agent (table `agent_languages`) ; distinct de `agents.locale` (langue de l'interface).
- **T13c** (#58) langue de la demande : choisie, ou détectée dans l'email (fonction pure `domain::language::detect`, dépendance à faire accepter) ; remplit `conversations.language`.
- **T13d** (#59, après a, b, c) round robin optionnel : agent disponible parlant la langue, sinon repli sur les autres disponibles, sinon non assignée ; `domain::routing::pick_assignee` pure ; verrou contre les ingestions simultanées.
Tests d'abord : `prop_pick_assignee_is_deterministic_and_fair`, `ac_p1_t13d_falls_back_when_no_speaker_available`, `ac_p1_t13d_away_agent_never_picked`, `ac_p1_t13c_detects_ar_fr_en_it_on_corpus`.

**[x] P1-T13c** — Langue de la demande (#58), en trois PR.
**T13c1** (livrée) : `domain::language::detect(objet, corps, Content-Language)`, pure et **sans dépendance**. L'arabe se reconnaît à son écriture (plus de la moitié des lettres) ; les lettres ajoutées à l'alphabet arabe par d'autres langues et les mots courants du persan l'écartent. Neuf langues en tout : huit à écriture latine (fr, en, it, es, de, nl, pt, tr) reconnues à leurs mots courants, avec un minimum, deux mots différents d'au moins trois lettres et une avance nette sur la deuxième langue. On lit ce que la personne a écrit (`quote::own_text`, sans citation, signature, adresse ni lien), 4 000 caractères au plus ; l'objet ne s'ajoute que si le corps ne suffit pas, et jamais celui d'une réponse ou d'un transfert. Moins de 20 lettres, mélange ou doute : langue inconnue, jamais devinée. L'en-tête `Content-Language` ne sert que si le texte ne conclut pas et ne le contredit pas (écart voulu avec l'issue, qui le plaçait avant le texte : voir DECISIONS et EMAIL §5bis). `domain::language::resolve` fixe l'ordre : langue choisie, détectée, langue du contact, inconnue. Corpus synthétique `fixtures/language/corpus.txt` (176 textes, dont 40 dans des langues qui doivent rester inconnues). `quote` reconnaît aussi les en-têtes de citation italiens.
Tests : `ac_p1_t13c_detects_ar_fr_en_it_on_corpus`, `ac_p1_t13c_subject_helps_only_when_the_body_is_not_enough`, `ac_p1_t13c_quoted_text_ignored`, `ac_p1_t13c_short_text_is_unknown`, `ac_p1_t13c_content_language_header_used`, `ac_p1_t13c_persian_and_urdu_are_not_called_arabic`, `ac_p1_t13c_addresses_and_links_do_not_count`, `ac_p1_t13c_mixed_scripts_need_a_majority`, `ac_p1_t13c_close_languages_are_not_guessed`, `ac_p1_t13c_explicit_choice_beats_detection`, `ac_p1_t13c_only_the_start_of_a_long_text_is_read`, `prop_detect_is_total_and_deterministic`, `prop_text_without_letters_follows_only_the_header`.
**T13c2** (livrée) : `mail::parse` lit la langue (`ParsedEmail.language` ; texte tiré du HTML pour un email en HTML seul ; `Content-Language` passé à `detect`). `store::ingest` écrit `messages.language` pour chaque message reçu et `conversations.language` une seule fois : à l'ouverture, ou par le premier message concluant du contact si elle était inconnue ; jamais par une réponse automatique, un avis de non-remise ou un tiers ; un doublon ne change rien. Aucune migration (colonnes de 0002). Corpus : `36-simple-it.eml`, `37-content-language.eml`.
Tests : `ac_p1_t13c_language_read_when_the_email_is_parsed`, `ac_p1_t13c_language_ignores_quoted_html_and_ambiguous_headers`, `ac_p1_t13c_reception_sets_the_language_of_a_new_request`, `ac_p1_t13c_language_is_filled_once_and_never_flips`, `ac_p1_t13c_automatic_email_does_not_set_the_language`, `ac_p1_t13c_only_a_person_who_is_the_contact_sets_the_request_language`.
**T13c3** (livrée) : la langue fait partie de l'état décidé (`Conversation::language`). L'agent la voit dans « Détails » (inconnue tant que rien ne l'a fixée ; un `viewer` la lit) et la corrige parmi les neuf langues reconnues, nommées dans leur propre langue (`Command::SetLanguage`, route `/c/{n}/language`, palette Ctrl K) : événement `LanguageChanged` à son nom et ligne d'audit `conversation.language_set` (code de la langue seulement) ; même langue : refus sans effet. La réception passe aussi par `decide` (`Command::SetLanguageFromEmail`, capacité `ReceptionCaps::language`) : même événement, au nom du système, refusé si la langue est déjà connue (une correction de l'agent n'est donc jamais écrasée), ligne verrouillée avant lecture. Migration 0033 : seul un code de 2 ou 3 lettres minuscules entre en base (`conversations.language`, `messages.language`), car une valeur illisible rendrait la demande inmodifiable.
Tests : `ac_p1_t13c_language_set_once_by_reception_then_corrected_by_agent`, `ac_p1_t13c_agent_can_correct_language_audited`, `ac_p1_t13c_reception_records_the_language_event`.

**[x] P1-T14 — Filtres de l'inbox** (#60, F-INBOX-2) : priorité, ancienneté, agent, statut, canal, langue (après T13c), tri par priorité puis ancienneté, pastilles de filtres retirables. Lève le report décidé en P1-T8d pour les colonnes déjà remplies. Le filtre par étiquette est livré (T11b2).
**[x] T14a** (lot 1) : filtres par **priorité** (`?priority=urgent|high|normal|low`) et par **agent** (`?assignee=me|unassigned`), cumulés entre eux, avec l'étiquette et avec la vue (une demande doit tout passer) ; valeur vide : pas de filtre ; valeur inconnue : 400, jamais ignorée. Un seul formulaire GET sans script, dans un panneau « Filtres » replié. La page suivante garde les filtres. Les compteurs des vues ne changent pas (aucune requête de plus). Le tri par défaut (priorité, puis la plus ancienne d'abord) existait déjà (`ac_p1_t8a_pagination_bounded_and_stable`).
Tests : `ac_p1_t14_filter_by_priority`, `ac_p1_t14_filter_by_assignee_me_and_unassigned`, `ac_p1_t14_filters_combine_with_and`, `ac_p1_t14_invalid_value_is_400_not_ignored`, `ac_p1_t14_filters_survive_pagination`, `ac_p1_t14_filter_bar_shows_current_choices`, `ac_p1_t14_filters_same_for_every_role`, `ac_p1_t14_assignee_filter_names_are_fixed_and_round_trip`.
**[x] T14b** (lot 2) : une **pastille** par filtre posé (« Priorité haute × ») ; la suivre retire ce filtre et garde les autres ; « Retirer les filtres » à leur suite. Le panneau « Filtres » reste replié : les pastilles disent ce qui est posé. **Ouvrir une demande garde la liste filtrée** à côté d'elle (liens de la liste, demandes récentes, page suivante, retour après une action), avec ses pastilles. À côté d'une demande, un filtre illisible ou une étiquette inconnue est abandonné sans erreur (la demande reste lisible, aucune pastille ne l'annonce) ; sur la liste seule, il reste refusé (400, ou 404 pour l'étiquette).
Tests : `ac_p1_t14_chips_remove_one_filter_each`, `ac_p1_t14_open_request_keeps_filters`, `ac_p1_t14_unreadable_filter_beside_request_is_dropped`, `ac_p1_t14_action_keeps_readable_filters`.
**[x] T14c1** (lot 3) : filtre par **ancienneté** (`?older=1d|3d|7d|30d`, « Reçue il y a plus de… ») : la date de création comparée à l'horloge de l'application, en durée écoulée (3 jours = 72 heures), le seuil exact exclu. Filtre par **un agent précis** (`?assignee=<identifiant>`), choisi par son nom parmi les agents assignables ; un compte désactivé garde ses demandes et son filtre ; identifiant d'aucun agent ou d'un lecteur (`viewer`, à qui rien ne s'assigne) : 404 sur la liste seule, abandonné à côté d'une demande (comme l'étiquette inconnue). **Paramètre répété : une seule règle** pour la vue, la page suivante et chaque filtre : une valeur illisible parmi les répétitions suffit à refuser, sinon la dernière l'emporte.
Tests : `ac_p1_t14_filter_older_than_threshold`, `ac_p1_t14_filter_by_named_agent`, `ac_p1_t14_repeated_parameter_one_rule`, `ac_p1_t14_age_filter_names_and_cutoff`, `ac_p1_t14_list_filters_by_agent_and_age`.
**[x] T14c2** (lot 4) : filtre **« Attend notre réponse »** (`?reply=awaited` : demande ouverte dont le dernier message vient du contact, la pastille bleue de la liste) ; tri **« Les plus récentes d'abord »** (`?sort=recent` : dernière activité en tête, sans regarder la priorité ; la page suivante le garde ; il voyage avec les filtres, pastille comprise) ; commandes de la palette sur la liste : « Filtrer par priorité, agent, ancienneté, réponse attendue, étiquette », « Trier la liste » (elles ouvrent le panneau replié et posent le focus sur le champ) et « Retirer les filtres » quand un filtre est posé.
Tests : `ac_p1_t14_filter_awaiting_reply`, `ac_p1_t14_sort_recent_first`, `ac_p1_t14_palette_filter_commands`, `ac_p1_t14_palette_opens_filter_panel` (navigateur), `ac_p1_t14_reply_filter_and_sort_names`, `ac_p1_t14_list_filters_awaiting_and_sorts_recent`.
**[x] T14d** (lot 5) : filtre par **langue** (`?language=<code>|und`) : les neuf langues qu'un agent peut donner, chacune nommée dans sa propre langue, puis « Inconnue » (`und` : demande sans langue) ; une langue reçue hors de cette liste reste filtrable par son code (choix et pastille la nomment par son code) ; valeur qui n'est pas un code en minuscules (`FR`, `fr-FR`) : 400 sur la liste, abandonnée à côté d'une demande ; pastille, liens, page suivante et commande de palette « Filtrer par langue » comme les autres filtres ; nombre de requêtes inchangé, mesuré sur le jeu de volume (pire cas 10 ms, aucun index ajouté).
Tests : `ac_p1_t14_language_filter_names`, `ac_p1_t14_list_filters_by_language`, `ac_p1_t14_filter_by_language`, `ac_p1_t14_palette_filter_commands` (complété).
P1-T14 est terminée. Le filtre par **canal** reste reporté avec le widget (P3-T3), comme décidé en P1-T8d : seul l'email existe, un filtre à un seul choix ne servirait à rien. Le statut est porté par les vues (pas de filtre en double sans besoin exprimé).

**[x] P1-T15 — Historique par adresse email et alerte de doublons** (#61, F-CONV-2, F-CONTACT-2) : toutes les demandes d'une même adresse (contacts provisoires compris), bandeau « autre demande ouverte », confirmation avant envoi (avec T11d), page d'historique. Un contact non vérifié ne montre qu'un compteur (F-WIDGET-4b).
Tests d'abord : `ac_p1_t15_same_address_lists_other_requests_across_contacts`, `ac_p1_t15_unverified_contact_sees_count_only`.
**[x] T15a** : `store::inbox::address_requests` (remplace `recent_requests`) : autres demandes du contact et de tout contact, fiche ou provisoire, qui porte une de ses adresses (casse ignorée), en cours d'abord, au plus 5, totaux exacts ; contact provisoire : `Hidden { total }`, rien d'autre ; vues d'une fiche, les demandes d'un contact provisoire sont marquées « adresse non confirmée » et hors du bandeau ; index partiel `contacts (unverified_email)` (migration 0034). `domain::history::possible_duplicate` (24 h, ou même objet sans préfixes). Bandeau « autres demandes en cours » au-dessus du fil (agent assigné, doublon possible), compteur seul pour une adresse non confirmée. Tests : `ac_p1_t15_*` de `store/tests/recent_requests.rs`, `domain::history`, `web/tests/conversation_screen.rs`.
**[x] T15b** : page `/c/{numéro}/history` : toutes les demandes de la même personne (même règle que T15a, celle d'où l'on vient comprise et marquée), la plus récente d'abord, par pages de `limits::HISTORY_PAGE_MAX` (25) avec curseur `?before=` (clé `(created_at, id)`), nombre exact ; adresse non confirmée : nombre seul (F-WIDGET-4b). Lien « Voir tout l'historique » sous « Demandes récentes ». Tests : `ac_p1_t15_history_*` de `store/tests/address_history.rs` et `web/tests/conversation_screen.rs`.
**[x] T15c** : confirmation avant envoi quand une autre demande en cours de la même personne (adresse confirmée) est assignée à un autre agent ou a une réponse en file (`delivery = 'queued'`) : 409, rien n'est écrit, le message d'état nomme chaque demande (lien ouvert dans un autre onglet, raison, agent assigné) et « Envoyer quand même » renvoie le formulaire avec `confirm=1` (seule valeur admise). Décision pure `domain::history::send_warning` ; `OtherRequest` porte `assignee_id` et `reply_queued`. Vérifié parmi les `limits::RECENT_REQUESTS_MAX` premières demandes (en cours d'abord, puis assignées ou avec une réponse en file), après `decide` ; une demande d'adresse non confirmée ne compte jamais. Migration 0035 : index partiel `messages (conversation_id) WHERE delivery = 'queued'`. Tests : `ac_p1_t15_send_warning_only_for_confirmed_in_progress_requests`, `ac_p1_t15_other_requests_carry_assignee_id_and_queued_reply`, `ac_p1_t15_send_requires_confirmation_when_other_open_request_assigned_elsewhere`, `ac_p1_t15_send_confirmation_ignores_unconfirmed_address`, `ac_p1_t15_send_confirmation_e2e`. P1-T15 est terminée.

**[ ] P1-T16 — Contacts et accusé de réception** (ancien second « P1-T13 » : l'identifiant était porté par deux tâches, renuméroté le 13 déc. 2026)
Fiche, historique, fusion ; accusé automatique (EMAIL §4.2). La fusion devra suivre `contacts.merged_into` dans `store::inbox::address_requests` (P1-T15).
Tests d'abord : `prop_ack_never_echoes_input`, `ac_p1_t16_no_ack_to_autoreply_or_noreply`, `ac_p1_t16_one_ack_per_24h`.

**[ ] P1-T17 — Corpus email complet** (ancien second « P1-T14 », renuméroté le 13 déc. 2026)
Outil `tools/anonymize-eml` (règles déterministes, sans IA, EMAIL §7), au moins 100 `.eml` relus par un humain + `expected.json` ; test de corpus en CI.
Tests d'abord : le test de corpus lui-même (100 %).

**[x] P1-T18 — Surveillance des tâches de fond** (ajoutée le 13 déc. 2026 ; accord du conseil d'architecture du 9 déc., priorité 1 : « une relève morte = des demandes perdues sans témoin »)
**[x] T18a** : `jobs::supervise` relance après `TASK_RESTART_DELAY` (30 s) toute tâche de fond morte (panique, erreur), avec une ligne d'erreur au journal ; issue `Exit` (`Stopped`, `Disabled`, `Failed`) rendue par chaque tâche ;
la panique de la relève d'une boîte n'est plus avalée (`ingest_all` rend `Failed`, comme lorsque toutes les boîtes ont un secret refusé) ; une panique ne laisse au journal que l'endroit du code, jamais son message.
Email « poison » : le traitement de chaque email est isolé (`unless_panic`) ; s'il panique, c'est un essai compté, et l'email finit en `failed` (visible dans `/admin/emails`) au lieu de bloquer les suivants.
Tests : `ac_p1_t18_panicking_task_is_restarted`, `ac_p1_t18_failed_task_is_restarted`, `ac_p1_t18_disabled_task_is_not_restarted`, `ac_p1_t18_stop_during_restart_delay_ends_supervision`,
`ac_p1_t18_mailbox_panic_fails_the_ingestion`, `ac_p1_t18_ingestion_without_mailbox_is_disabled`, `ac_p1_t18_ingestion_without_blob_dir_fails`, `ac_p1_t18_ingestion_with_every_secret_refused_fails`, `ac_p1_t18_stopped_task_ends_supervision_without_pause`, `ac_p1_t18_guard_passes_the_value_through`, `ac_p1_t18_guard_contains_a_panic`,
`ac_p1_t18_poison_email_fails_without_blocking_the_next`, `ac_p1_t18_panic_log_has_no_payload`, `ac_p1_t18_panics_unwind_in_every_profile`.
Non couvert : une boîte au secret refusé parmi d'autres valides attend toujours le redémarrage (OPERATIONS §2) ; une panique de la **relève** d'une boîte relance la relève de toutes.
**[x] T18b** : battement de chaque boucle (`jobs::heartbeat`, donné à chaque mise en attente avec la durée annoncée) et sonde interne `/tasksz`, distincte de `/readyz` (que `deploy.sh` utilise) : `ok`, ou 503 avec les noms des boucles muettes depuis plus que leur attente annoncée plus `TASK_STALL_GRACE` (60 min). Elle voit une boucle **bloquée sans être morte** et une tâche qui meurt à chaque relance **avant d'avoir fait un tour** ; elle ne voit pas une boucle qui tourne et échoue à chaque tour (journal), une tâche qui fait un tour puis meurt à chaque relance (journal), ni une seule boîte bloquée parmi plusieurs (un battement pour toute la relève). Fermée au public par Caddy. Tests : `ac_p1_t18_*` de `jobs/tests/heartbeat.rs`, `ac_p1_t18_tasks_probe_names_stalled_tasks`, `ac_p1_t18_tasks_probe_not_public`, `ac_p1_t18_pause_beats_and_announces_its_delay`, `ac_p1_t18_supervised_task_is_named_then_retired_when_it_ends`, `ac_p1_t18_restart_wait_does_not_beat`. Reste, avec P2-T7 : une minuterie du serveur qui lit la sonde et l'alerte externe.
**[x] T18c** : débuts de traitement comptés en base (migration 0029, `inbound_starts`). Avant de lire le brut d'un email, le traitement inscrit un début (`store::ingest::count_start`) ; dès qu'il revient (issue inscrite, verrou ou panne), il l'efface du compte (`forget_start`). Ce qui reste compte donc les traitements **jamais revenus** : le processus est mort en chemin (mémoire épuisée), ce que `unless_panic` ne voit pas. Après `PROCESS_MAX_STARTS` (3) débuts sans retour, l'email passe en `failed` **sans être relu** (visible dans `/admin/emails`, brut gardé) et les suivants sont traités. Avant, il était repris en premier à chaque redémarrage, sans fin.
Tests : `ac_p1_t18_start_is_recorded_before_the_email_is_read`, `ac_p1_t18_email_that_kills_the_process_fails_unread`, `ac_p1_t18_email_below_the_start_limit_is_still_processed`, `ac_p1_t18_outage_does_not_count_a_start`, `ac_p1_t18_ordinary_failure_leaves_no_start`, `ac_p1_t5_locked_email_deferred_not_failed` (complété), `ac_p1_t18_starts_counted_and_forgotten_per_email`, `ac_p1_t18_starts_stop_just_past_the_limit`, `ac_p1_t18_starts_cannot_be_deleted_or_moved_by_the_app`.
Limites dites : le compte dit que le processus est mort pendant cet email, pas que l'email en est la cause. L'email en tête de file étant toujours le même, une boucle de redémarrages due à **autre chose** met en échec à tort un email sain toutes les trois morts survenues en plein traitement (journal : « processus mort plusieurs fois pendant le traitement de cet email » ; ils se rejouent, OPERATIONS §3). L'adresse de l'expéditeur d'un tel email n'est pas lue, donc l'effacement ne le retrouve pas par l'adresse. Un email qui ferait tomber la **base** plutôt que l'application n'est pas couvert (panne : le lot s'arrête, comme avant). Une seule instance de l'application est supposée (ARCHITECTURE).

**[~] P1-T19 — Mise en forme des réponses** (ajoutée le 14 déc. 2026 à la demande du propriétaire, maquette validée le même jour : l'email reçu par le contact et l'affichage des messages dans la demande étaient bruts et peu lisibles)
**[x] T19a** : `domain::richtext::blocks` (pur) découpe un texte brut en paragraphes, listes à puces (`- `, `* `, `• `), listes numérotées (qui commencent à 1) et liens ; un lien n'est reconnu que pour une adresse écrite en entier (`http://` ou `https://`), bornée par `RICH_LINK_MAX_CHARS`, et son texte affiché est l'adresse elle-même. L'email envoyé (`mail::compose`, EMAIL §4.1) devient une carte lisible : texte de l'agent mis en forme, signature avec l'initiale et le nom, dernier message du contact cité dans un bloc discret (jamais mis en forme : ni lien ni liste), rappel « répondez simplement à cet email » avec le numéro de la demande, alignement à droite en arabe. Toujours sans image, script ni ressource distante ; la partie texte brut ne change pas.
Tests : `ac_p1_t19_paragraphs_split_on_blank_lines`, `ac_p1_t19_bullets_and_numbered_lists`, `ac_p1_t19_list_continues_across_blank_lines`, `ac_p1_t19_numbered_list_keeps_the_written_numbers`, `ac_p1_t19_misleading_addresses_stay_text`, `ac_p1_t19_trailing_punctuation_is_not_part_of_the_link`, `ac_p1_t19_no_letter_is_lost_with_list_marks`, `ac_p1_t19_list_marks_need_a_space_and_a_start_at_one`, `ac_p1_t19_links_only_full_http_addresses`, `ac_p1_t19_link_longer_than_the_limit_stays_text`, `ac_p1_t19_no_visible_character_is_lost`, `ac_p1_t19_links_are_always_safe_addresses`, `ac_p1_t19_email_has_paragraphs_lists_and_links`, `ac_p1_t19_quoted_text_is_never_formatted`, `ac_p1_t19_email_signature_reference_and_direction` ; `ac_p1_t9b_mail_out_snapshots_fr_ar_en` et `ac_p1_t9b_html_has_no_script_or_tracking` mis à jour.
Non fait : la date du message cité (le fuseau du contact est inconnu) ; l'essai dans de vrais logiciels de messagerie (Gmail, Outlook), à faire sur le staging.
**[x] T19b** : affichage des messages dans la demande avec la même mise en forme (nom, heure locale et canal au-dessus du message, signature et citation repliées sous un seul bouton, long message raccourci, messages qui se suivent groupés ; pièces jointes en pastilles quand P1-T7 les fournit). Une adresse n'est pas un lien dans un message signalé par un avertissement. Le HTML de l'expéditeur reste dans son iframe isolée (EMAIL §6).
**[x] P1-T19c** : champ de réponse (gras, liste, lien avec libellé, aperçu de l'email), en deux PR :
**[x] T19c1** : gras et lien avec libellé dans le texte d'un agent, par une syntaxe écrite dans le texte (le corps stocké reste du texte) : `**texte**` et `[libellé](https://adresse)`, reconnus par `domain::richtext::authored_blocks` pour une réponse d'agent seulement, jamais pour un texte reçu ou cité. Un libellé qui ressemble à une adresse est refusé. Rendu dans l'email (HTML ; texte brut par `authored_plain`) et dans la demande. Trois boutons sous le champ de réponse (gras, liste, lien) et Ctrl B, par `waqf-compose.js`.
Tests : `ac_p1_t19c_bold_in_agent_text`, `ac_p1_t19c_stray_stars_stay_text`, `ac_p1_t19c_link_with_label_in_agent_text`, `ac_p1_t19c_label_that_looks_like_an_address_is_refused`, `ac_p1_t19c_malformed_labelled_links_stay_text`, `ac_p1_t19c_received_text_never_gets_bold_or_label`, `ac_p1_t19c_plain_text_of_agent_text`, `ac_p1_t19c_long_unclosed_marks_stay_fast`, `ac_p1_t19c_agent_text_without_marks_is_unchanged`, `ac_p1_t19c_named_links_are_always_safe` (domain) ; `ac_p1_t19c_email_has_bold_and_labelled_link`, `ac_p1_t19c_quoted_text_never_gets_bold_or_label` (mail) ; `ac_p1_t19c_agent_reply_shows_bold_and_labelled_link`, `ac_p1_t19c_reply_field_has_format_buttons` (web) ; `ac_p1_t19c_format_buttons_e2e` (navigateur).
Non fait : l'aperçu de la liste (inbox) montre encore les étoiles et les crochets tels qu'ils sont écrits.
**[x] T19c2** : « Aperçu de l'email » avant l'envoi : le HTML que `mail::compose` produirait (`mail::compose::preview_html`, par où passe aussi l'envoi), montré dans une iframe isolée, sans rien écrire en base. Le lien « Aperçu de l'email » est sous le champ de réponse ; `POST /c/{number}/preview` (CSRF, droit de répondre) fabrique l'aperçu et rend l'iframe, `GET /c/{number}/preview` le sert une seule fois à la session qui l'a demandé, sous la CSP des emails affichés (EMAIL §6). Entre les deux, il attend en mémoire au plus `PREVIEW_VALIDITY` (60 s), `PREVIEW_PENDING_MAX` au plus ; table pleine, le plus ancien cède sa place.
Tests : `ac_p1_t19c_preview_is_the_html_part_of_the_email` (mail) ; `ac_p1_t19c_preview_context_quotes_what_the_send_would_quote` (store) ; `ac_p1_t19c_preview_shows_the_email_in_an_isolated_frame`, `ac_p1_t19c_preview_writes_nothing`, `ac_p1_t19c_preview_needs_the_right_to_reply`, `ac_p1_t19c_preview_is_private_single_use_and_short_lived`, `ac_p1_t19c_preview_quotes_only_what_the_email_would_quote`, `ac_p1_t19c_preview_of_empty_or_too_long_text_is_explained`, `ac_p1_t19c_reply_field_offers_the_email_preview`, `ac_p1_t19c_preview_table_never_refuses_when_full` (web) ; `ac_p1_t19c_email_preview_e2e` (navigateur).
Constat : la langue d'une conversation n'est pas encore remplie, donc l'email part avec les formules en français même pour un contact arabophone ; l'aperçu le montre tel quel. La détection de la langue reste à faire (P1-T9b : `fr` tant que la conversation n'a pas de langue).

**[~] P1-T20 — Correctifs de l'essai en conditions réelles** (ajoutée le 15 déc. 2026 : le propriétaire a trouvé l'outil pénible à l'usage ; essai fait dans son navigateur sur le staging, fenêtre d'ordinateur portable de 1280 × 529 px utiles ; rapport hors dépôt). Par ordre de gravité, une PR par lot :
**[x] T20a** : réponse sans perte ni gêne. Le texte du champ de réponse est gardé dans le `sessionStorage` de l'onglet, par demande, à chaque saisie : il survit à un changement du panneau (priorité, assignation, langue), à F5 et à la collision (T11d) ; il est effacé quand l'envoi est accepté, et « Annuler l'envoi » remet le texte annulé dans le champ. Le fil est ramené en bas une fois les polices et la page chargées (« Annuler l'envoi » était à moitié caché). Champ de réponse compact : deux lignes vide, il grandit avec le texte jusqu'à 40 % de la hauteur ; outils et « Envoyer » sur une ligne ; l'aide « Ctrl K » se cache quand la place manque.
Tests : `ac_p1_t20_draft_survives_a_panel_change`, `ac_p1_t20_draft_cleared_after_send_and_back_after_cancel`, `ac_p1_t20_cancel_button_in_view_on_a_laptop`, `ac_p1_t20_reply_field_leaves_room_to_read`.
**[ ] T20b** : « Reporter » avec choix du délai, échéance affichée et vue « Reportées » (aujourd'hui 24 h fixes et la demande disparaît des vues).
**[ ] T20c** : enregistrement des champs du panneau sans rechargement de la page, passage à la demande suivante après « Résoudre ».
**[ ] T20d** : langue de l'interface choisie par l'agent (aujourd'hui celle du navigateur, anglais pour un navigateur en italien) et menu du profil.

---

## P2 — Robustesse, exploitation, marche parallèle (≈ 20 sessions)

**[ ] P2-T1 — Simulation déterministe** : crate `sim` (VERIFICATION §4), `MemoryRepo` passant la batterie de contrat de `PgRepo` (+ sous-ensemble nocturne sur PostgreSQL), invariants déjà implémentés à cette date (INV-1 à INV-6, INV-8, INV-9, INV-11 ; INV-7 ajouté en P2-T8b, INV-10 en P5-T1), `regressions.txt`, 200 graines en CI, 1 000 la nuit tant que le dépôt est privé (10 000 ensuite).
Ajout du 14 déc. 2026 à P2-T1 : version légère d'abord, sans bibliothèque de simulation (l'horloge et l'aléa sont déjà injectés) ; ajouter la panne brutale (arrêt à un instant quelconque, puis reprise : aucune demande perdue, aucun envoi en double). D'ici là, ne plus ajouter de logique métier dans `store`.
**[x] P2-T2a — Mutation sur chaque PR et TESTING honnête** (demande du propriétaire, 9 déc. 2026) : job CI `mutants` et recette `just mutants-diff` (`cargo-mutants --in-diff`, sur le seul code Rust modifié par la PR ; un mutant manqué fait échouer) ; TESTING.md dit pour chaque couche si elle est en place, prévue (avec sa tâche) ou non planifiée. Tests : `ac_p2_t2a_mutants_on_pr_diff`, `ac_p2_t2a_testing_doc_matches_reality`.
**[ ] P2-T2b — Preuves et mutation complète** : preuves K8, K9 (le job Kani existe depuis P0-T1), `cargo-mutants` sur tout `domain`, `mail::thread`, `ai::verify` avec seuils (TESTING §2), chaque semaine.
**[ ] P2-T3 — Fuzzing** : cibles (parseur email, nettoyeur, normalisation arabe, jeton de réponse), corpus versionné, workflow de nuit.
**[ ] P2-T4 — SLA et tâches planifiées** : échéances (durées écoulées en UTC), auto-résolution à 168 h, auto-clôture à 720 h, réveil des `Snoozed`, vue « en retard ». Tests : AC-CONV-2, preuve K8.

**[x] P2-T4a — Réveil des demandes reportées** (avancé avant le reste de P2-T4 : accord du conseil du 9 déc., « Reporter » était offert sans réveil). Commande `WakeSnoozed` du domaine (acteur système, refusée avant l'heure et hors `Snoozed`), `PgRepo::due_snoozed` (les plus anciennes d'abord, par pages de `WAKE_BATCH_MAX`, au plus `WAKE_PASS_PAGES_MAX` pages par passage), tâche de fond `reveil` (`jobs::timers`, un passage toutes les `WAKE_POLL_INTERVAL`, surveillée comme les autres). Une demande illisible ou refusée par la base est journalisée et ne retient pas les suivantes. Tests : `ac_p2_t4_wake_*` (domaine), `ac_p2_t4_snoozed_conversation_reopens_when_due`, `ac_p2_t4_wake_leaves_undue_and_unsnoozed_alone`, `ac_p2_t4_wake_continues_after_one_refused_write`, `ac_p2_t4_wake_stops_on_database_outage`, `ac_p2_t4_wake_worker_runs_until_stop` et les autres `ac_p2_t4_wake_*` de `jobs/tests/timers.rs`. Restent pour P2-T4 : échéances, auto-résolution, auto-clôture, vue « en retard ».
**[ ] P2-T5 — Recherche agents** : FTS + normalisation arabe + trigrammes, syntaxe `tag:` `lang:` `from:`. Tests : `prop_arabic_normalize_idempotent`, `ac_p2_t5_search_under_500ms_100k` (données synthétiques).
**[ ] P2-T6 — Rapports** : F-REPORT-1 et export CSV. Tests : chiffres attendus sur un jeu de données construit.
**[ ] P2-T7 — Sauvegardes et surveillance** : pgBackRest, restic, script d'exercice de restauration automatisé, Uptime Kuma, GlitchTip, alertes. Test : `ac_p2_t7_restore_drill_passes` (CI hebdomadaire sur VM jetable ou conteneur).
**Note pour P2-T8b** (relecture sécurité de P0-T8a, B4) : purger les invitations utilisées ou expirées depuis N jours (email de la personne invitée),
borne du nombre d'invitations en attente dans `domain::limits`, et durée de conservation dans SECURITY §7 (décision de Bello).

**[ ] P2-T8a — Administration** (agents, rôles, équipes, tags, boîtes, paramètres) · **[ ] P2-T8b — RGPD** (rétention, export d'un contact, effacement selon la liste de DATA_MODEL). Tests : AC-CONTACT-1, `ac_p2_t8b_erasure_*` (une par ligne de la liste d'effacement), `ac_p2_t8a_last_admin_cannot_be_removed`.
Ajout du 14 déc. 2026 à P2-T8b : la liste des identifiants effacés (sans donnée personnelle) est gardée et rejouée après toute restauration de sauvegarde, pour qu'une personne effacée ne revienne pas. Test : `ac_p2_t8b_erasure_replayed_after_restore`.
**P2-T9 — Demandes sensibles : retirée le 9 déc. 2026** (décision du propriétaire) : ces demandes sont traitées par toute
l'équipe comme les autres, une étiquette ordinaire suffit (SPEC §9). Le dispositif déjà codé (visibilité réservée, audit des
lectures, refus de résolution, `CanResolveSensitive`) est retiré (PR #106) ; la colonne `sensitive` est supprimée ensuite par
la migration 0028 (OPERATIONS §2) ; seul l'interdit pour le bot et l'IA reste.
**[ ] P2-T10 — Mode marche parallèle** : envoi désactivé par boîte, rapport quotidien de comparaison (Message-ID reçus vs attendus), tableau d'écarts. Ajout du 14 déc. 2026 : cette comparaison de la boîte et du registre des emails reçus reste en service après la bascule (rapprochement permanent), elle ne sert pas qu'à l'essai.
**[retirée] P2-T11 — Spécification Quint** (décision de Bello du 7 déc. 2026 : la valeur ne justifie pas le coût ; le protocole reste couvert par les preuves K4, les tests sur modèle et la simulation ciblée).
**[ ] P2-T12 — Notifications aux agents** (F-NOTIF-1) : mention, assignation, SLA proche ; résumé par email via l'outbox ; Web Push facultatif. Tests : `ac_p2_t12_sla_warning_notified_once`.
**[ ] P2-T13 — Export complet de portabilité** (F-GDPR-3) : base + fichiers, format documenté, réservé à l'admin avec ré-authentification. Tests : `ac_p2_t13_export_roundtrip` (export puis import sur une base vide : mêmes comptes).
**[ ] P2-T14 — Export de l'audit en Object Lock** (F-ADMIN-2) : envoi quotidien du JSONL signé vers un stockage objet S3 compatible avec rétention verrouillée. Tests : `ac_p2_t14_daily_export_uploaded`, `ac_p2_t14_export_verifies_chain`.
Exigences (relecture de sécurité de la PR #18) :
- Job : boucle sur `export_after` jusqu'à `complete`, dans un nombre fixe d'itérations, puis alerte (B4). Il lance `verify_export` juste après l'export et **avant** l'envoi ;
  sur `BrokenChain`, `Detached` ou `AnchorMissing`, alerte de SECURITY §10 sans contenu (numéro de ligne et `seq` seulement), et le fichier part quand même, marqué altéré (B6).
- Ancre : le `last_hash` du dernier fichier vérifié se relit **depuis le stockage verrouillé**, jamais depuis la base ; 32 octets nuls pour le tout premier export.
- Chemin : répertoire fixe de la configuration, jamais d'une requête ; nom fait de nombres et de la date (`audit-AAAAMMJJ-<premier_seq>-<dernier_seq>.jsonl`).
- Écriture atomique : fichier temporaire dans le même répertoire, `create_new` (O_EXCL) et `O_NOFOLLOW`, mode `0600`, écriture, `fsync`, `rename`, `fsync` du répertoire ; jamais d'écrasement.
- Envoi : bucket en Object Lock mode *compliance*, rétention 5 ans ; relecture et `verify_export` après l'envoi.
- Clé : `LoadCredential`, taille bornée par `SECRET_FILE_MAX_BYTES`, 32 octets aléatoires ou plus (hexadécimal ou base64, `OsRng`), distincte de toute autre clé de l'application (B2) ;
  tampon de lecture effacé après `AuditExportKey::from_bytes`, ou `zeroize` par un ADR (B1) ; trousseau de clés de vérification seule choisi par le `kid` de l'en-tête (B3).
  Règle à écrire dans SECURITY §8 : un préfixe de contexte par usage HMAC.
- Journaux du job : nombre de lignes, `seq` de début et de fin, empreinte finale ; jamais le contenu d'une ligne.
- À long terme (§9 d'ARCHITECTE) : si un tiers doit vérifier un export sans pouvoir en signer, ADR pour Ed25519 avec une clé hors serveur ; le champ `format` permet ce changement.
**[ ] P2-T16 — Rétention côté boîte mail** (condition G de l'architecte, P1-T2) : au-delà de 90 jours (réglable), déplacer les emails relevés vers
un dossier d'archive ou les supprimer de la boîte IMAP, pour tenir la rétention de SECURITY §6 ; le choix est à faire avec Bello. Côté application, la purge à
90 jours (P2-T8b) supprime le blob et garde la ligne du registre avec un statut `purged`. Tests : `ac_p2_t16_old_emails_leave_mailbox`,
`ac_p2_t8b_purged_email_never_resurrected` (une relecture complète de la boîte ne recrée pas un email effacé).
**[ ] P2-T15 — (facultatif) CSAT** (F-REPORT-1) : enquête de satisfaction 1 à 5 après résolution, sans pixel de suivi.
**[x] P2-T17 — Email canari** (ajoutée le 14 déc. 2026, avant la marche parallèle) : à rythme fixe, l'outil s'envoie un email par la vraie boîte du support et vérifie qu'il est devenu un email reçu et traité dans le délai fixé ; sinon la sonde interne le dit et une alerte part. Le canari ne crée pas de demande visible des agents. But : prouver de bout en bout, comme le vit une mosquée, que rien ne se perd (DNS, boîte, relève, traitement, base). Limites et délais dans `domain::limits`.
**[x] T17a** : reconnaître la sonde à la réception. `domain::canary::ProbeToken` (jeton de 32 octets porté par le sujet, forme exacte exigée), migration 0030 (`canary_probes` : empreinte du jeton, heures d'envoi et de retour ; issue `canary` des emails), `store::canary` (`record_sent`, `seen`), et le traitement qui s'arrête sur une sonde reconnue. Un sujet de sonde ne cache jamais un email : jeton inconnu, rejoué, d'une autre boîte ou d'une sonde de plus de 24 h (`CANARY_PROBE_MAX_AGE`), l'email devient une demande ordinaire.
Tests : `ac_p2_t17_token_round_trips_through_the_subject`, `ac_p2_t17_arbitrary_subject_is_not_a_probe`, `ac_p2_t17_near_miss_subjects_are_not_probes`, `ac_p2_t17_token_is_hidden_from_debug_output`, `ac_p2_t17_probe_is_seen_once`, `ac_p2_t17_unknown_or_foreign_token_is_not_a_probe`, `ac_p2_t17_email_already_decided_does_not_consume_the_probe`, `ac_p2_t17_app_cannot_rewrite_a_probe`, `ac_p2_t17_probe_email_opens_no_conversation`, `ac_p2_t17_forged_or_replayed_probe_becomes_a_request`, `ac_p2_t17_only_a_full_length_token_is_a_probe`, `ac_p2_t17_probe_older_than_the_limit_is_not_seen`, `ac_p2_t17_app_cannot_insert_a_seen_probe`, `ac_p2_t17_folded_subject_is_still_a_probe`, `ac_p2_t17_probes_count_as_settled_emails`, `ac_p2_t17_stuck_and_full_batches`.
Limite dite : le brut d'une sonde reste dans le stockage comme celui de tout email (une ligne et un petit fichier par sonde, sans donnée personnelle).
**[x] T17b** : envoyer et juger. Réglage `canary = true` de `config.toml` (éteint par défaut). Tâche de fond `canari` (`jobs::canary`) : toutes les minutes, pour chaque boîte activée, elle regarde si la dernière sonde qui a eu 15 min pour revenir est revenue, et envoie une sonde neuve une fois par heure, par la boîte elle-même (de la boîte à la boîte). La sonde est inscrite avant l'envoi et ne passe pas par l'outbox : un envoi qui échoue devient une sonde perdue, ce qui est le signal voulu. Verdict : la sonde interne `/tasksz` répond 503 avec `canari_perdu`, et une ligne d'erreur part au journal à la première perte, à chaque changement, puis à chaque sonde envoyée tant que la perte dure. Si le canari lui-même ne peut plus travailler (base en panne, sonde due non inscrite), `/tasksz` dit `canari_en_panne`. La panne d'une boîte n'arrête pas les autres. Seules les sondes de moins de 2 h sont jugées (pas de fausse alerte après une extinction) et une sonde datée du futur est ignorée. Les sondes de plus de 7 jours (168 h) sont effacées. Procédure : OPERATIONS §2 et §4.
Tests : `ac_p2_t17_probe_is_due_once_per_period`, `ac_p2_t17_watched_mailboxes_report_last_probe_and_loss`, `ac_p2_t17_old_probes_are_purged`, `ac_p2_t17_probe_email_carries_the_token_in_its_subject`, `ac_p2_t17_one_probe_per_mailbox_per_period`, `ac_p2_t17_probe_sent_then_received_keeps_the_canary_healthy`, `ac_p2_t17_failed_send_becomes_a_lost_probe`, `ac_p2_t17_no_token_no_probe`, `ac_p2_t17_pass_purges_old_probes`, `ac_p2_t17_alert_on_change_then_once_per_probe`, `ac_p2_t17_task_runs_until_stop_and_publishes_the_verdict`, `ac_p2_t17_health_names_a_lost_canary`, `ac_p2_t17_probe_tokens_come_from_the_system_rng`, `ac_p2_t17_canary_disabled_by_default`, `ac_p2_t17_one_failing_mailbox_does_not_stop_the_others`, `ac_p2_t17_failed_pass_is_published_as_broken`, `ac_p2_t17_stale_and_future_probes_do_not_mislead`.
Décidé là : une sonde revenue par le dossier des indésirables compte comme revenue (un vrai email arrivé là devient aussi une demande : le chemin a tenu) ; le brut des sondes n'est pas purgé à part, il suivra la durée de conservation du brut (P2-T8b). Reste hors de cette tâche : l'alerte externe qui lit `/tasksz` (P2-T7).
**[ ] P2-T18 — Empreinte de l'audit hors serveur** (ajoutée le 14 déc. 2026, avant la marche parallèle) : chaque jour, la dernière empreinte de la chaîne d'audit (numéro de ligne et empreinte, aucune donnée personnelle) part vers un endroit que le serveur ne peut pas réécrire ; la vérification compare la chaîne en service aux empreintes déjà parties. Complète P2-T14 sans la remplacer : l'export complet en stockage verrouillé reste prévu. Tests : `ac_p2_t18_*`.
Choix du propriétaire (14 déc. 2026) : un email quotidien envoyé par l'outil, par la boîte du support, vers une adresse qu'il règle.
**[x] T18a** : le relevé et le passage quotidien, sans branchement. Migration 0031 (`audit_anchors` : une ligne par empreinte partie, ajout seul), `store::audit_anchor` (`head` et `missing` lisent le journal avec le rôle `app_ro`, seul à en avoir le droit ; `last_sent` lit le relevé et `record` y ajoute, avec `app_rw`), `mail::compose::audit_anchor` (numéro de ligne et empreinte, rien d'autre du journal), `jobs::audit_anchor::pass` (contrôle des empreintes déjà parties, puis envoi s'il est dû ; l'empreinte n'est inscrite qu'après un envoi réussi, un envoi raté est retenté au passage suivant). Le rôle d'écriture de l'application ne reçoit aucun droit sur le journal. Limites dites : le relevé est sur le même serveur que le journal, donc un écart veut dire « journal retouché ou relevé faussé » et l'absence d'écart ne prouve rien ; la preuve est la comparaison d'un email reçu avec le journal (T18b). Ce qui est ajouté puis retiré entre deux envois ne se voit pas. Tests : `ac_p2_t18_head_is_the_last_audit_line`, `ac_p2_t18_sent_anchors_are_checked_against_the_log`, `ac_p2_t18_app_cannot_rewrite_sent_anchors`, `ac_p2_t18_anchor_email_carries_the_line_number_and_its_hash`, `ac_p2_t18_anchor_is_due_once_per_period`, `ac_p2_t18_head_is_sent_once_a_day_then_recorded`, `ac_p2_t18_failed_send_is_reported_and_retried`, `ac_p2_t18_anchor_without_matching_log_line_is_counted`, `ac_p2_t18_only_the_latest_anchors_are_checked`, `ac_p2_t18_anchor_dated_in_the_future_is_refused`.
**[x] T18b** : brancher. Réglage `audit_anchor_to` de `config.toml` (absent : rien ne part). Tâche de fond `empreinte_audit` (un passage par heure, un envoi par jour) qui lit le journal par une seconde connexion au rôle `app_ro` (secret `db_ro_password`, deux connexions au plus). Verdict dans `/tasksz` : `audit_ecart` (le relevé et le journal ne concordent pas) et `empreinte_en_panne` (envoi dû non parti, ou passage impossible) ; la sonde ne dit jamais « journal intact ». Commande `app audit-check <ligne> <empreinte>` : compare un email reçu au journal en service et fait recalculer la chaîne par la base (codes de sortie : 0 conforme, 2 écart, 1 non vérifié). Adresse et secrets contrôlés avant de lancer la moindre tâche. `jobs::health::Health` réunit boucles muettes, canari et audit. Procédure : OPERATIONS §2 et §4. Tests : `ac_p2_t18_task_publishes_its_verdict_until_stop`, `ac_p2_t18_health_names_audit_alarms`, `ac_p2_t18_received_anchor_is_checked_against_the_log`, `ac_p2_t18_anchor_address_and_check_command`, `ac_p2_t18_verification_recomputes_the_chain`.
**[x] T18c** : fichiers de déploiement du staging. `setup-server.sh` crée le secret `db_ro_password` ; `set-ro-password.sh` donne ce mot de passe au rôle `app_ro` (jamais affiché ni passé en argument) ; l'option `compose.audit.yaml`, ajoutée par `deploy.sh` quand la configuration règle `audit_anchor_to` (un seul réglage, jamais d'adresse sans son secret), monte le secret dans `app` et déclare le service `audit-check`, qui ne reçoit que ce secret. C'est une option et non une partie de `compose.yaml` : un secret exigé par la pile ordinaire aurait fait échouer la livraison suivante, retour arrière compris, sur un serveur où il n'existe pas encore. Tests : `ac_p2_t18_audit_overlay_adds_only_the_read_secret`, `ac_p2_t18_deploy_adds_the_audit_overlay_only_when_asked`, `ac_p2_t18_read_role_password_set_without_showing_it`. Reste au propriétaire : choisir l'adresse de destination et suivre OPERATIONS §2 sur le serveur.
**[ ] P2-T19 — Ligne de journal unique** (ajoutée le 14 déc. 2026, avant la marche parallèle) : une ligne par requête web et par passage de tâche de fond (route ou tâche, issue, durée, temps passé en base, nombre de requêtes SQL, rôle), sans aucun champ de texte libre. Elle donne latence, trafic, erreurs et saturation sans outil en plus. Tests : `ac_p2_t19_*`, dont un test qui refuse tout champ libre.
**[x] T19a** : la ligne « requete » du web (`web::access_log`) : méthode (nom connu ou `AUTRE`), gabarit de route, statut, issue (`ok`, `redirect`, `client_error`, `server_error`, `abandoned` pour une requête sans réponse), durée en millisecondes ; en `ERROR` pour une panne, en `INFO` sinon. Elle remplace la ligne par défaut de la bibliothèque. Tests : `ac_p2_t19_one_line_per_request_with_fixed_fields_only`, `ac_p2_t19_redirect_has_its_own_outcome`, `ac_p2_t19_abandoned_request_still_writes_its_line`, `ac_p2_t19_duration_is_in_whole_milliseconds`, `ac_p2_t19_outcome_follows_the_status_class`.
**[x] T19b** : la ligne « passage » des tâches de fond (`jobs::pass_log`) : tâche (le nom de `/tasksz`), issue (`ok` ou `failed`), éléments traités, durée en millisecondes. Un passage qui n'avait rien à faire n'écrit rien ; un passage raté s'écrit en `WARN`. Tâches couvertes : `traitement`, `envoi`, `controle_envoyes`, `reveil`, `purge_pieces_jointes`, `copie_images`, `canari`, `empreinte_audit`. La relève n'en a pas : elle reste à l'écoute du serveur de messagerie, son passage n'a pas de durée qui dise quelque chose, et chaque email relevé est compté par la ligne du traitement. La boucle d'envoi passe de `app` à `jobs::outbox::run_batch`, où elle est testée. Tests : `ac_p2_t19_pass_line_has_fixed_fields_only`, `ac_p2_t19_idle_pass_writes_nothing`, `ac_p2_t19_failed_pass_is_a_warning`, `ac_p2_t19_counts_are_kept_whole`, `ac_p2_t19_processing_pass_writes_its_line`, `ac_p2_t19_wake_pass_writes_its_line`, `ac_p2_t19_canary_pass_writes_its_line`, `ac_p2_t19_anchor_pass_writes_its_line`, `ac_p2_t19_render_pass_writes_its_line`, `ac_p2_t19_purge_pass_writes_its_line`, `ac_p2_t19_send_batch_counts_what_it_handled`, `ac_p2_t19_settled_counts_checks_done`. Un passage interrompu garde le compte de ce qu'il avait déjà fait (`envoi`). Non testé de bout en bout : la ligne de `envoi` et `controle_envoyes` (leur boucle n'a pas de test ; le compte qu'elles écrivent en a un).
**[x] T19c** : la ligne « requete » porte aussi `role` (le rôle de l'agent reconnu par sa session, `aucun` sinon ; jamais son identité), `queries` (nombre de requêtes SQL finies pendant le traitement) et `db_ms` (leur durée cumulée). Le compte est tenu par requête web (`web::access_log`) ; il est nourri par le journal du service (`app`), qui reçoit de sqlx la durée de chaque requête SQL et n'en écrit jamais la ligne, quel que soit `log_level`, requête lente comprise (avant, une requête de plus d'une seconde écrivait son texte SQL en `warn`). Compte approché : `BEGIN` n'est pas compté, les réglages d'une connexion neuve sont portés à la requête web qui l'ouvre, l'attente d'une connexion libre n'est pas dans `db_ms`, et les requêtes SQL d'une requête web abandonnée ou lancées dans une tâche à part ne sont pas comptées. `log_level = "debug"` n'écrit rien de plus que `info`, comme avant. Tests : `ac_p2_t19_request_line_names_the_role_and_the_database_work`, `ac_p2_t19_database_work_is_tallied_per_request`, `ac_p2_t19_query_events_are_counted_and_never_written`, `ac_p2_t19_real_queries_reach_the_tally_without_their_text`.
**[x] P2-T20 — Budget de vitesse des écrans** (ajoutée le 14 déc. 2026, avec la marche parallèle ; faite le 15 déc. 2026, avant elle : les écrans existent, et la mesure a trouvé deux lenteurs à corriger avant d'y brancher une vraie boîte) : un test échoue si la liste des demandes ou une demande dépasse **200 ms** sur un jeu de volume, ou si un écran fait plus de requêtes SQL que son budget (liste : 6, 7 avec un filtre par étiquette ; demande : 12). Le jeu de démonstration n'a que 10 demandes et ne dit rien de la vitesse : la mesure se fait sur une année d'activité inventée (`crates/web/tests/fixtures/volume.sql` : 36 000 demandes, 108 000 messages, 12 000 contacts, une discussion de 300 messages ; sans HTML, pièce jointe ni note interne). Mesuré avant de fixer le seuil : chaque écran coûtait 28 à 41 ms et ce temps grandissait avec le nombre de contacts (l'adresse du contact se lisait sans index) ; la vue *Résolues* triée par dernière activité coûtait 629 ms (toute la vue était lue, aperçus compris, avant d'en garder 50). Corrigé : migration 0032 (index `contact_emails (contact_id)` et `conversations (status, updated_at DESC, id DESC)`) ; `store::inbox::list` choisit d'abord les demandes de la page avant de lire contact, aperçu et marques ; dans le tri par dernière activité, la page suivante part directement de son point de départ dans l'index. L'index du tri suffit à lui seul pour le cas mesuré (629 ms à moins de 10 ms) ; le choix de la page d'abord borne le coût quand aucun index ne peut être suivi (29 ms sans l'index). Après correction : 4 à 17 ms sur une année, 8 à 55 ms sur cinq ans (mesure à la main, `docs/TESTING.md` §2). Limites dites : le test mesure le temps du serveur, base comprise, sans le réseau ni le navigateur ; un ralentissement qui reste sous 200 ms sur une année ne se voit pas, et retirer un seul des deux correctifs de la liste non plus ; dans le tri par défaut (priorité puis ancienneté), une page lointaine relit la vue depuis son début (dernière page de *Résolues* : 13 ms sur une année, 55 ms sur cinq ans), comme la vue filtrée « réponse attendue » lit toutes les demandes ouvertes (11 ms pour 1 800 ouvertes) ; ces temps supposent que PostgreSQL calcule le plan avec les valeurs de la requête (son réglage par défaut, `plan_cache_mode = auto`) : avec un plan générique forcé, la liste coûterait environ 500 ms. Tests : `ac_p2_t20_screens_answer_within_the_budget_on_a_year_of_requests`, `ac_p2_t20_sql_queries_do_not_grow_with_the_data`, `ac_p2_t20_volume_set_has_the_announced_shape`.

> **Point de décision (fin de P2)** : marche parallèle de 2 semaines sans perte ? Sinon, réévaluer l'option Chatwoot (ADR 0011).
> **Critère d'arrêt (ADR 0011)** : si P1 n'est pas vert après 30 sessions consacrées à P1, on réévalue Chatwoot avant de continuer.

---

## P3 — Widget (≈ 8 sessions)

**[ ] P3-T1 — API publique `/w/v1`** : création de conversation, preuve de travail auto-hébergée, champ piège, limites de débit (IP, email, global), domaines jetables, jetons de suivi hachés **envoyés uniquement par email**, contact provisoire tant que l'email n'est pas vérifié (F-WIDGET-4, 4b). Tests : AC-WIDGET-1, AC-WIDGET-5, AC-WIDGET-6, `ac_p3_t1_pow_required`.
**[ ] P3-T2 — Web component** : Shadow DOM, i18n, RTL, accessibilité clavier, budget de taille en CI. Tests : AC-WIDGET-2, AC-WIDGET-3 (partie RTL).
**[ ] P3-T3 — Formulaire, pièces jointes, mention d'information, page de suivi et réponse**, et filtre de l'inbox par **canal** (`?channel=`, reporté de P1-T14 : il n'a de sens qu'avec un second canal). Tests : AC-WIDGET-4, E2E de bout en bout.
**[ ] P3-T4 — Intégration sur une page de démonstration** (pas sur les sites de l'association), documentation d'intégration, et **page hébergée** du formulaire utilisable par le bouton « Contacter le support » de l'application mobile (lien ou vue web).

## P4 — Centre d'aide, base de connaissances, bulletins (≈ 10 sessions)

**[ ] P4-T1 — Modèle et éditeur KB** (collections, articles, versions, traductions, statuts, images nettoyées).
**[ ] P4-T2 — Centre d'aide public** (rendu, SEO, `hreflang`, sitemap, données structurées, recherche, « utile ? »). Tests : AC-HC-2.
**[ ] P4-T3 — Outils d'export et d'import Intercom** (MIGRATION_INTERCOM §2), rapport, redirections 301. Tests : AC-HC-1 sur un export de test fourni par l'association.
**[ ] P4-T4 — Bulletins** (F-BULLETIN), affichage en moins de 60 s, liaison et réponse groupée avec aperçu. Tests : AC-BULLETIN-1, `ac_p4_t4_visible_in_widget_within_60s`.
**[ ] P4-T5 — Rappels de relecture et traductions à mettre à jour.**

## P5 — Bot déterministe et éditeur (≈ 27 sessions)

Spécification validée par le propriétaire le 15 déc. 2026 : `docs/BOT.md`, ADR 0016, SPEC §11 (F-BOT-1 à F-BOT-10, AC-BOT-1 à AC-BOT-8). Neuf tâches, 27 lots de code d'au plus 400 lignes de production et une opération ; la branche principale reste livrable après chaque lot. Tests nommés `ac_p5_t<n>_…` (chaque lot complète la liste ci-dessous pour les exigences de BOT.md qu'il réalise, et TRACEABILITY avec elle), propriétés `prop_bot_…`. « Terminé » pour chaque lot, en plus de la règle du dépôt : tests vus rouges d'abord ; aucun mutant manqué ; TRACEABILITY, SCHEMAS et DATA_MODEL à jour dans le même lot ; pour un écran : clavier seul, arabe, sombre, 390 et 320 px, contrôle d'accessibilité. Un palier n'est clos qu'après son essai avec cinq personnes (BOT §2), noté dans DECISIONS. Les lots marqués « sécurité » passent une relecture de sécurité séparée. L'ancienne tâche « macros générées depuis l'arbre » disparaît : la bibliothèque de P1-T12 la remplace. Le palier 1 peut vivre seul : le contenu entre par import (T3d) et la première version par la commande du serveur (T3b) ; son essai se fait sur le bot d'exemple.

**[ ] P5-T1 — Modèle et règles** (`domain::bot`, pur). Lots : **a** plan bien formé, limites `BOT_*` de `domain::limits`, longueurs en points de code, caractères (ajout d'une bibliothèque de normalisation Unicode à proposer au propriétaire) ; **b** vérification « prêt », codes de message, générateurs de test (dépend de P1-T12) ; **c** moteur, table d'écrans, preuve **K10** ; **d** modifications pures, comparaison de deux plans. Invariant INV-10 ajouté à la simulation.
Tests d'abord : `prop_bot_outline_always_well_formed`, `ac_p5_t1_malformed_outline_rejected`, `ac_p5_t1_text_limits_exact_and_plus_one`, `ac_p5_t1_findings_complete_and_ordered`, `ac_p5_t1_findings_carry_no_text`, `ac_p5_t1_ready_only_from_validator`, `prop_bot_every_screen_has_fixed_buttons`, `prop_bot_step_total`, `prop_bot_screens_match_step`, `prop_bot_tree_human_exit`, `kani_bot_outline_human_exit`, `ac_p5_t1_no_association_specific_constant`.
**[ ] P5-T2 — Fichier d'échange** (`kb::bot_format`). Lot unique : JSON canonique numéroté par format, exemple neutre converti de `docs/BOT_TREE.yaml` en JSON **et complété** pour être « prêt » (au moins 2 sujets par thème, textes fr, ar et en, trois sortes de sujets seulement) ; le YAML est retiré. Tests d'abord : `prop_bot_export_roundtrip_bytes`, `ac_p5_t2_hostile_file_rejected`, `ac_p5_t2_errors_carry_no_value`, `ac_p5_t2_repository_has_only_example`, `ac_p5_t2_example_is_ready`.
**[ ] P5-T3 — Versions** (`store::bot`, migration). Lots : **a** tables `bot_*` (BOT §5, remplacent `bot_trees`), changements en attente, opérations ; **b** mise en ligne, retour, arrêt et relance, première version par commande du serveur (sécurité) ; **c** jeton de ré-authentification étendu au geste et à l'empreinte du contenu, blocage de 24 heures, capacités du bot distinctes de `CanEditKb` (texte, structure, mise en ligne ; le commentaire de `CanEditKb` cesse de citer le bot) (sécurité) ; **d** import, export, caviardage (sécurité).
Tests d'abord : `ac_p5_t3_version_append_only`, `ac_p5_t3_single_pointer_initially_stopped`, `ac_p5_t3_response_edit_not_live_until_published`, `ac_p5_t3_macro_of_cited_response_uses_live_text`, `ac_p5_t3_publish_atomic_with_audit`, `ac_p5_t3_concurrent_publish_one_wins`, `ac_p5_t3_library_edit_after_review_refuses_publish`, `ac_p5_t3_each_reauth_gesture_refused_without_token`, `ac_p5_t3_token_bound_to_gesture_and_digest`, `ac_p5_t3_quarantine_all_triggers`, `ac_p5_t3_quarantine_boundaries`, `ac_p5_t3_tampered_version_stops_bot`, `ac_p5_t3_starts_stopped_after_restore`, `ac_p5_t3_rollback_exact_copy`, `ac_p5_t3_publish_quota_per_account`, `ac_p5_t3_import_only_pending`, `ac_p5_t3_redaction_keeps_digest_blocks_restore`, `ac_p5_t3_audit_logs_alerts_carry_no_content`, `ac_p5_t3_bad_config_refuses_start`.
**[ ] P5-T4 — Parcours public**. Lots : **a** composant de parcours dans `widget/` (suit une table, aucune règle, aucune insertion de HTML) ; **b** adresse publique, repli sur le formulaire (sécurité) ; **c** intégration au bouton, dernier sujet et version dans la demande (remplacent `conversations.bot_path`, le chemin se déduit du plan de la version) (dépend de P3-T1 et P3-T2), mention IA prête (F-WIDGET-8) ; **d** page de démonstration `/demo` du site d'essai.
Tests d'abord : `ac_p5_t4_component_has_no_engine`, `ac_p5_t4_component_has_no_html_sink`, `ac_p5_t4_public_never_serves_pending`, `ac_p5_t4_public_ignores_session`, `ac_p5_t4_fail_closed_to_form`, `ac_p5_t4_example_source_ignores_database`, `ac_p5_t4_stale_or_forged_path_dropped_same_reply`, `ac_p5_t4_demo_never_creates_conversation`, `ac_p5_t4_rtl_mixed_text_journey`.
**[ ] P5-T5 — Palier 1, voir** (`web::kb_bot`). Lots : **a** plan et panneau en lecture, recherche ; **b** aperçu en cadre isolé (essai technique sous la CSP d'abord) ; **c** historique, arrêt et relance (sécurité) ; **d** signalement, vue « À faire » (lien depuis une demande après P5-T4c).
Tests d'abord : `ac_p5_t5_role_gesture_matrix_exhaustive`, `ac_p5_t5_viewer_sees_live_only`, `ac_p5_t5_stored_markup_inert_on_every_screen`, `ac_p5_t5_preview_frame_isolated`, `ac_p5_t5_no_banned_word_in_templates`, `ac_p5_t5_tree_keyboard_journey`, `ac_p5_t5_second_stop_needs_reauth`, `ac_p5_t5_reflow_320`, `ac_p5_t5_query_count_fixed`.
**[ ] P5-T6 — Palier 2, corriger**. Lots : **a** corriger un texte, traduire, conflit sans perte (sécurité) ; **b** mettre en ligne une correction, retirer un sujet (sécurité) ; **c** page « Relire et mettre en ligne » (sécurité) ; **d** revenir à une version ; **e** deuxième personne pour les changements à risque (sécurité).
Tests d'abord : `ac_p5_t6_save_has_no_public_effect`, `ac_p5_t6_stale_edit_rejected_input_kept`, `ac_p5_t6_source_change_marks_translations`, `ac_p5_t6_single_fix_shows_all_languages`, `ac_p5_t6_remove_now_in_theme_of_two`, `ac_p5_t6_publish_refusals_keep_note`, `ac_p5_t6_review_page_has_no_component_script`, `ac_p5_t6_risky_change_needs_second_person`, `ac_p5_t6_phone_journeys`.
**[ ] P5-T7 — Palier 3, réorganiser** (décidé après l'essai du palier 2, BOT §12 V2). Lots : **a** ajouter, lier une réponse, retirer ; **b** monter, descendre, déplacer (sans glisser) ; **c** annuler son dernier geste.
Tests d'abord : `ac_p5_t7_full_theme_offers_no_add`, `ac_p5_t7_move_without_dragging`, `ac_p5_t7_undo_own_last_gesture`, `ac_p5_t7_link_unusable_response_refused`.
**[ ] P5-T8 — Chiffres**. Lots : **a** réception des événements, compteurs, purge (sécurité) ; **b** chiffres dans l'écran, revue mensuelle.
Tests d'abord : `ac_p5_t8_stats_no_personal_column`, `ac_p5_t8_bad_event_ignored_same_reply`, `ac_p5_t8_small_counts_masked_everywhere`, `ac_p5_t8_stats_purged_after_retention`, `ac_p5_t8_review_reminders`.
**[ ] P5-T9 — Import du vrai contenu** (opération, sans code). Préalables du propriétaire (BOT §12) ; conversion de l'ancien export **hors du dépôt**, sur le poste qui détient le contenu ; import en production bot arrêté ; relecture par l'équipe dans l'aperçu ; relance par l'administrateur. Procédures dans OPERATIONS (mettre en ligne, revenir en arrière, version refusée au chargement, restauration). Le bot de l'ancien outil reste en service jusqu'à la réussite de l'essai du palier 2 (V6).

## P6 — IA pour les agents (≈ 10 sessions)

Préalable : **AIPD réalisée** et fournisseur LLM inscrit au registre des traitements (SECURITY §7).

Règle ajoutée le 14 déc. 2026 (à écrire dans `docs/AI.md` au début de P6) : aucune fonction d'IA ne réunit données privées, contenu venu de l'extérieur et moyen de sortie vers l'extérieur ; un test prouve qu'un brouillon produit par l'IA ne fait jamais charger une adresse externe.

**[ ] P6-T1 — Port LLM et adaptateurs** (API Anthropic, Bedrock EU, `ScriptedLlm`), budgets, délais, masquage. Tests : `prop_redact_reversible_and_complete`, `ac_p6_t1_budget_cutoff`.
**[ ] P6-T2 — Retriever v1 et assemblage du contexte** (AI §3), cache de prompt. Tests : Hit@5 sur un mini jeu doré (30 cas).
**[ ] P6-T3 — Traduction (A1) et résumé (A2)** dans la page conversation.
**[ ] P6-T4 — Suggestions (A3).**
**[ ] P6-T5 — Brouillons (A4)** : contrat de sortie, `ai::verify` V1-V10, insertion dans l'éditeur, traçabilité. Tests : `prop_verify_rejects_fake_quotes`, `prop_time_guard`, tests des gardes religieuse et « compte de mosquée » (F-SENSITIVE-3 : lien vers la procédure officielle seulement).
**[ ] P6-T6 — Harnais d'évaluation** (format du jeu doré, métriques, juge Opus en batch, rapport, job CI réduit).

## P7 — IA pour les utilisateurs (≈ 8 sessions)

**[ ] P7-T1 — Réponse du bot (A5) en mode ombre** (rien n'est montré, tout est mesuré).
**[ ] P7-T2 — Jeu doré complet** (300 cas + 50 injections) et calibration du juge avec 50 notes humaines.
**[ ] P7-T3 — Activation progressive** par produit et pourcentage, coupe-circuit, tableau de suivi. Condition : seuils d'AI §7 atteints.
**[ ] P7-T4 — (facultatif) Audit de la base par l'IA (A6).**

## P8 — Bascule (≈ 6 sessions + calendrier de l'association)

**[ ] P8-T1 — Test d'intrusion** du staging (propriétaire) + corrections ; test de charge.
**[ ] P8-T2 — Rapport de marche parallèle** et go/no-go (MIGRATION_INTERCOM §4).
**[ ] P8-T3 — Bascule email, puis widget, puis redirections** ; 30 jours d'observation.
**[ ] P8-T4 — Clôture** : résiliation d'Intercom, demande d'effacement, documentation finale, passation (au moins 2 mainteneurs formés).

## Après la bascule (non planifié)

- F-CONV-5 — Fusion de conversations (réversible 24 h).
- Installation en une commande pour une autre association (ADR 0014) : une question (le nom de domaine), puis certificat, sauvegarde quotidienne et mises à jour automatiques. Règle à tenir d'ici là : tout l'état de l'outil tient dans un seul dossier du serveur.
- Décodage des emails dans le processus isolé `render` (sans réseau ni secret) : à réexaminer après le test d'intrusion (P8-T1).

---

## Calendrier indicatif (bénévole, environ 6 à 10 h par semaine)

| Phase | Sessions | Semaines (indicatif) |
|---|---|---|
| P0 | 15 | 4 |
| P1 | 22 | 6 |
| P2 | 20 | 5 (+ 2 à 4 de marche parallèle en arrière-plan) |
| P3 | 8 | 2 |
| P4 | 10 | 3 |
| P5 | 27 | 7 |
| P6 | 10 | 3 |
| P7 | 8 | 2 (+ 2 à 4 de mode ombre) |
| P8 | 6 | 2 |
| **Total** | **≈ 126** | **≈ 7 à 9 mois** |
