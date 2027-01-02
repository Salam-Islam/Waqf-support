# TESTING — stratégie de tests

Principe : **une exigence non testée n'existe pas.** Chaque `AC-…` de SPEC.md correspond à au moins un test nommé
`ac_<phase>_<tache>_<cas>` (ex. `ac_p1_t5_reply_to_closed_creates_new`) ou à une preuve listée dans VERIFICATION.md.
La correspondance exigence → tâche → test est tenue dans `TRACEABILITY.md` ; un script de CI (`ac_p0_t1_traceability_complete`) vérifie que chaque `AC-…` y figure
et que chaque test cité existe dans le code, à ce nom exact ; seul un test marqué « (à écrire) », d'une tâche pas finie, peut manquer.

## 1. Les couches (forme « trophée » : beaucoup d'intégration réaliste, un cœur couvert par des propriétés)

La colonne **État** dit ce qui tourne vraiment aujourd'hui. `en place` : l'outil est lancé par `just check`, la CI ou une
recette du `justfile`. `prévu (Px-Ty)` : rien ne tourne encore, la tâche du PLAN le livrera. `non planifié` : aucune tâche
ne le prévoit. Le test `ac_p2_t2a_testing_doc_matches_reality` vérifie qu'un outil `en place` (entre accents graves dans
la colonne Outil) apparaît bien dans la CI, le `justfile`, `tools.toml`, un `Cargo.toml` ou `e2e/package.json`, et qu'une
tâche `prévu` est encore ouverte dans le PLAN.

| Couche | Outil | Où | Quand | État |
|---|---|---|---|---|
| Types | compilateur, `clippy` `-D warnings` (+ `clippy::pedantic` sur `domain`) | tout | chaque build | en place |
| Propriétés | `proptest` | `domain`, `mail`, `kb`, `ai`, `testkit` | `just check` | en place |
| Propriétés à états (suites d'actions comparées à un modèle) | `proptest-state-machine` : remplacé par le simulateur à graine de la crate `sim` (P2-T1b, sans bibliothèque, décision du 22 déc. 2026) | `domain`, `sim` | `just check` | non planifié |
| Sorties attendues | fichiers écrits à la main (`fixtures/mail/out`, `expected-*.txt`), comparés par les tests | emails sortants, corpus | `just check` | en place |
| Intégration base | `sqlx` (base jetable par test, copie de la base modèle migrée : `testkit::db::fresh`, §3 ; `sqlx::test` pour les seuls tests qui jouent les migrations eux-mêmes) sur un vrai PostgreSQL 18 | `store`, `web`, `jobs`, `testkit` | `just check` (`just test` démarre le PostgreSQL 18 de `deploy/dev/compose.yaml`) | en place |
| Image Docker | `docker` piloté par les tests `ac_p0_t9a_*` (profil nextest `image`) | `testkit` (`tests/image.rs`) | CI (job `image`) + `just image` | en place |
| Chart Helm | chart rendu par l'image de Helm (épinglée, lancée avec `docker`) et scripts essayés avec de faux programmes, tests `ac_p2_t53_*` (profil nextest `image`) ; restauration jouée sur le PostgreSQL du chart avec les vraies migrations ; pas de vrai cluster en CI | `testkit` (`tests/helm.rs`, `tests/helm_restore.rs`) | CI (job `image`) + `just image` | en place |
| Intégration email | Dovecot (IMAP réel, profil nextest `mail`), via `mail-test` | `mail` | CI (job `image`) + `just mail-test` | en place |
| Corpus email | `fixtures/mail/**/*.eml` (166 fichiers synthétiques) | `mail` (analyse, catégorie), `jobs` (fils, `expected.json`) | `just check` | en place |
| Test de mutation sur le diff | `cargo-mutants` (`--in-diff`, §6) | code Rust modifié par la PR | CI (job `mutants`, sur PR) + `just mutants-diff` | en place |
| Mutation complète avec seuils | `cargo-mutants` (`just mutants-score`) | `domain` (dont le rattachement des emails, `domain::threading`) et `ai::verify` | chaque dimanche (`mutation.yml`) : `ai::verify` en entier, un huitième de `domain`, différent chaque semaine (échantillon, sans garantie d'avoir tout vu) | en place |
| Simulation déterministe | crate `sim` (`MemoryRepo` et sa batterie de contrat commune avec `PgRepo`, P2-T1a ; simulateur `sim::world`, graines rejouées de `crates/sim/regressions.txt`, `just sim SEED=…`, P2-T1b) | domaine, `MemoryRepo`, réception, réponses et envoi modélisés ; et le vrai code de `store` et `jobs` sur PostgreSQL, comparé au modèle (demandes, journal, outbox, réponses, destinataires) et arrêté à un ordre SQL choisi, ou croisé avec un second processus à chaque ordre (`sim/tests/postgres`, `just sim-pg`, P2-T1c1 et c2) | 200 graines en mémoire et 6 sur PostgreSQL (plancher d'activité exigé) à chaque `just check` ; la nuit de 1 000 graines n'est pas branchée (P2-T1c4, change la CI) | en place |
| Preuves bornées | `kani` | `domain` (`proofs.rs`, 19 preuves : K1 à K4, K6 à K11) | CI (job `kani`, si `domain` change) | en place ; K5 retirée (9 déc. 2026) |
| Fuzzing (§7) | `cargo-fuzz` | analyse d'un email, nettoyage HTML, normalisation arabe de la recherche, jeton de réponse | 10 min par cible chaque nuit (`fuzz.yml`) + `just fuzz <cible>` ; corpus rejoué par `just check` (`crates/mail/tests/fuzz_corpus.rs`) | en place |
| Bout en bout | `@playwright/test` sous Chromium seulement (l'enrôlement du premier administrateur d'abord, puis les fichiers `equipe-*`, qui portent les parcours de l'équipe, puis le centre d'aide public et les autres serveurs) | parcours agent, pages publiques | CI (job `e2e`) + `just e2e` | en place ; parcours de la §5 : voir la §5 |
| Accessibilité | `@axe-core/playwright` | les écrans de l'agent et leurs états (24 contrôles) | CI (job `e2e`) | en place |
| Budget de vitesse des écrans | `sqlx` (`crates/web/tests/speed_budget.rs`, jeu de volume `fixtures/volume.sql` : une année d'activité inventée) | liste des demandes, page d'une demande | `just check` | en place |
| Performance | `k6` ou `oha` sur le staging | widget, inbox | avant bascule, puis mensuel | non planifié |
| Évaluation IA | harnais `eval` | `ai` (tâche `brouillons_ia`, éteinte par défaut) | voir AI.md §7 | prévu (P6-T6) |
| Sécurité | `cargo-deny` (dont alertes RustSec), `gitleaks`, `trivy` | tout | CI + veille quotidienne (`veille.yml`) | en place |
| Sécurité dynamique | ZAP baseline | application déployée | nuit | non planifié |

## 2. Seuils (bloquants en CI)

| Mesure | Seuil | État |
|---|---|---|
| Tests | 100 % verts, aucun `#[ignore]`, aucun `test.skip`, `test.fixme` ni `test.only` dans le navigateur (`ac_p2_t2a_no_test_is_skipped`) | en place |
| Mutation sur le diff d'une PR | aucun mutant manqué ; une exclusion se justifie dans la recette `mutants-diff` du `justfile` (`--exclude`), relue comme du code | en place |
| Mutation complète (part des mutants détectés) | `domain` ≥ 90 % sur chaque part de la semaine ; `ai::verify` ≥ 85 % | en place (`mutation.yml`, P2-T2b) |
| Couverture de lignes (indicative, `cargo-llvm-cov`) | `domain` ≥ 95 %, global ≥ 80 % | non planifié (la mutation la remplace) |
| Corpus email | 100 % des fils et classifications attendus | en place (analyse et catégorie sur les 72 de la racine, fils sur `threads/`) |
| Simulation | 0 violation d'invariant sur les graines de CI | en place (200 graines en mémoire, P2-T1b ; 6 sur PostgreSQL, P2-T1c1) |
| Kani | toutes les preuves `#[kani::proof]` vérifiées | en place |
| Scripts du formulaire du site, et du parcours du bot | ≤ 30 Kio sans compression | en place (`contact_page.rs`, `bot_page.rs`) |
| Lighthouse (centre d'aide) | SEO ≥ 95, accessibilité ≥ 95 | prévu (phase P4) |
| Vitesse d'un écran (liste, demande) sur une année d'activité inventée, temps du serveur, meilleur de 5 essais | ≤ 200 ms ; requêtes SQL : 9 pour la liste (10 avec un filtre par étiquette), 20 pour une demande (plafonds écrits dans `speed_budget.rs`), le même nombre quelle que soit la taille de la base. Mesuré le 15 déc. 2026 : 4 à 17 ms. Base plus grosse, à la main : `WAQF_SPEED_VOLUME=180000 cargo nextest run -p web ac_p2_t20_screens --no-capture` (cinq ans : 8 à 55 ms) | en place |
| Durée de `just check` en CI | ≤ 10 min (sinon découper les jobs) | en place |

## 3. Conventions
- Nom des tests : `ac_<phase>_<tache>_<cas>` pour l'acceptation (`ac_p0_t5c_stale_version_rejected` : phase `p0`, tâche `t5c`, cas `stale_version_rejected` ; c'est le **seul** format), `prop_<invariant>` pour les propriétés, `kani_<propriete>` pour les preuves.
- Un test = un comportement. Chaque fichier de tests prépare ses données par de petites fonctions à lui (`fixture`, `conversation`, `agent`…). Des builders communs dans `testkit` (`ConversationBuilder`) seraient mieux, mais **n'existent pas** (aucune tâche).
- Base de test (P2-T2c) : `let (pool, _db) = testkit::db::fresh().await?;` sous `#[tokio::test]`. L'agent n'y a aucun droit réglable (P2-T39) : un test qui en suppose un le donne en clair ; `testkit::db::shipped` garde les valeurs de départ. Les migrations sont jouées une
  fois dans une base modèle (`waqf_tpl_<empreinte des migrations>`, créée sous verrou par le premier test, refaite quand une
  migration change) ; chaque test en reçoit une copie à lui (`CREATE DATABASE … TEMPLATE`), avec les réglages et les droits de
  base rejoués (une copie ne les reprend pas), supprimée quand `_db` est libéré, même si le test échoue (jamais `let (pool, _)`).
  `ac_p2_t2c_copy_matches_database_migrated_from_scratch` prouve que la copie égale une base migrée de zéro. Un test qui
  joue les migrations lui-même garde `#[sqlx::test(migrations = false)]`. `testkit/build.rs` fait recompiler `testkit` quand
  une migration change (`ac_p2_t2c_migrate_macro_rebuilds_on_new_migration`). Verrou consultatif : exclusif pour
  construire et nettoyer, partagé pour copier (le modèle ne peut pas disparaître entre la copie et la lecture de ses
  réglages). Nettoyage à chaque appel, sous le verrou exclusif pris sans attendre (tenu ailleurs : sauté, aucun test
  n'attend) : une copie `waqf_test_*` ou un modèle `waqf_tpl_*` d'une autre empreinte, sans session et créé depuis plus
  d'une heure (date du fichier `PG_VERSION` de la base), et toute construction `waqf_tpl_*_build` sont supprimés (bases
  laissées par un processus tué : Ctrl-C, délai de nextest, mémoire épuisée) ; aucune autre base n'est touchée. Un modèle
  retiré ainsi entre sa construction et sa copie (autre branche sur le même PostgreSQL) est reconstruit sous le verrou, et
  la copie réessayée une seule fois (`ac_p2_t2c_template_removed_before_copy_is_rebuilt`). Conditions : `DATABASE_URL`
  est un superutilisateur (`pg_stat_file`, rôles des migrations) et tous les processus de test se connectent à cette même
  base (un verrou consultatif ne vaut que dans une base).
- Horloge et aléa injectés (`FakeClock`, `SeededRng`) pour tout ce que le code décide. **Exceptions, à ne pas étendre** : quand la base compare elle-même à son horloge (`now()`), le test part de l'heure réelle
  (`jobs/tests/processing.rs`, `attachments.rs`) ; les budgets de temps mesurent une durée réelle (`speed_budget.rs`, `search_index.rs`) ; `proptest` tire une graine nouvelle à chaque passage et garde celles qui ont échoué (`*.proptest-regressions`).
- « B attend A » se montre par la base (`testkit::db::wait_for_locks`), jamais par une pause ; un refus se vérifie avec sa cause (code SQLSTATE ou erreur typée), jamais par `is_err()` seul.
- Aucune donnée réelle : toutes les fixtures sont inventées, écrites à la main, et le restent (P1-T17).
- Un bug trouvé = d'abord un test qui le reproduit (graine de simulation, cas de fuzzing ou `.eml`), ensuite le correctif.

## 4. Propriétés de référence à écrire (minimum)

| Nom | Énoncé |
|---|---|
| `prop_transitions_only_from_table` | Pour toute suite de commandes, chaque changement de statut appartient à la table d'ARCHITECTURE §5 |
| `prop_internal_note_never_emailed` | Aucune suite de commandes ne produit un `OutboundEmail` dont la source est une `InternalNote` |
| `prop_version_strictly_increments` | Chaque commande acceptée incrémente `version` de 1 ; une commande refusée ne la change pas |
| `prop_single_reply_per_version` | Deux `SendPublicReply` avec la même `expected_version` : au plus un est accepté |
| `prop_ingest_idempotent` | `ingest(x); ingest(x)` a le même effet que `ingest(x)` |
| `prop_thread_resolution_deterministic` | `resolve_thread` ne dépend que de ses entrées (même entrée → même sortie) |
| `prop_reply_token_roundtrip` | `parse(format(id)) == Some(id)` et toute altération d'un caractère du MAC → `None` |
| `prop_arabic_normalize_idempotent` | `n(n(s)) == n(s)` et `n` ne change pas un texte ASCII |
| `prop_macro_render_no_placeholders` | Le rendu d'une macro valide ne contient jamais `{{` |
| `prop_ack_never_echoes_input` | L'accusé de réception, d'un email ou du formulaire, ne contient aucune sous-chaîne de ≥ 8 caractères du message entrant |
| `prop_bot_tree_human_exit` | Pour tout plan « prêt », « Écrire à l'équipe » mène au formulaire en un clic depuis tout écran, et toute marche en avant atteint une réponse ou le formulaire en 3 clics au plus (K10) |
| `prop_verify_rejects_fake_quotes` | Toute citation qui n'est pas une sous-chaîne de la source fait échouer V3 |
| `prop_time_guard` | Toute sortie contenant une heure absente des citations est bloquée (V5) |
| `prop_redact_reversible_and_complete` | Après masquage, aucun email ni téléphone du corpus de test ne subsiste ; la réinjection redonne l'original |

## 5. Tests bout en bout indispensables (Playwright)
1. Invitation → enrôlement passkey → connexion → déconnexion.
2. Email entrant (via le Dovecot de test) → apparaît dans l'inbox → réponse → l'email reçu par le « client » est bien threadé → réponse du client → même conversation (`essentiels.spec.ts`, P2-T2f).
3. Collision : deux navigateurs, deux agents, réponses simultanées → 1 envoi, 1 avertissement, brouillon conservé.
4. Note interne avec mention → notification → jamais visible dans l'email ni sur la page de suivi.
5. Widget en arabe (RTL) : recherche → bot → formulaire → lien de suivi → réponse de l'agent visible → réponse du client.
6. Demande de changement d'administrateur : le sujet délicat mène à l'équipe ou à la réponse « procédure officielle » (F-SENSITIVE-3, BOT §4 ; `essentiels.spec.ts`).
7. Effacement RGPD : plus aucune trace recherchable.
8. Bulletin publié → visible dans le widget en moins de 60 s (`essentiels.spec.ts`).
9. Éditeur du bot (P5-T7, P5-T12) : chaque geste de la table d'équivalence de BOT §16 au glisser-déposer réel, au clavier seul et par le menu ; contrôle d'accessibilité du canevas et de la vue Plan en arabe, en sombre et à 320 px.

## 6. CI (GitHub Actions) : ce qui tourne aujourd'hui

`ci.yml`, sur chaque PR et chaque poussée vers main :
- `check` : origine des actions → fmt → clippy → nextest (unitaires, propriétés, intégration sur PostgreSQL 18, dont la traçabilité) → cargo-deny ; deux runners se partagent les tests nextest (`just test 1/2`, `2/2`), clippy tourne dans le premier ;
- `gitleaks` ; `kani` (si `domain` ou l'outillage change, 6 runners, preuves réparties selon leur durée mesurée) ; `e2e` (Playwright, Chromium, deux runners : partage par `WAQF_E2E_PART` dans `e2e/playwright.config.ts` ; `enrolment.spec.ts` enrôle l'administrateur, que les fichiers `equipe-*` reprennent l'un après l'autre) ; `image` (image Docker et ses tests, puis contrat IMAP sur Dovecot) ;
- `mutants` (**sur PR seulement**, 8 runners qui se partagent les mutants, 4 si la PR ajoute au plus 100 lignes de Rust hors `tests/`) : `just mutants-diff` mute le seul code Rust modifié par la PR et rejoue les tests des crates touchées.
  Les tests sans mutant ne sont pas rejoués avant (`check` les joue sur la même PR : s'il est rouge, `mutants` ne prouve rien) ; `just mutants-witness` vérifie d'abord que chaque crate à muter compile seule et que la base répond.
  Un mutant manqué fait échouer le job, même si un autre mutant a dépassé le délai (la recette lit la liste des manqués, pas le seul code de sortie).
  Chaque mutant n'est confronté qu'aux tests de **sa** crate : un test rangé dans une autre crate ne compte pas. Le correctif est un test qui le détecte. Si le mutant ne change rien d'observable
  (par exemple un message de journal), on l'exclut dans la recette `mutants-diff` du `justfile` (`--exclude` ou `--exclude-re`), avec une ligne de commentaire qui dit pourquoi ;
- `publish` (**main seulement**, après tous les autres) : Trivy, push vers GHCR, signature cosign, SBOM.

`veille.yml`, chaque jour : alertes RustSec, image publiée et images tierces rescannées, paquets npm.

`fuzz.yml`, chaque nuit (01 h 43 UTC) et à la main, jamais sur une PR : fuzzing, 10 min par cible, sur un seul runner (§7).

`mutation.yml`, chaque dimanche (03 h 17 UTC) et à la main, jamais sur une PR : mutation complète, 8 runners, une heure environ (§2).

Prévu, rien de cela ne tourne encore : la nuit de simulation, Playwright sous Firefox et
WebKit. Le déploiement en staging se fait à la main (OPERATIONS).

Les jobs lourds (Kani, mutation, fuzzing, simulation longue) tournent **en CI, pas dans la session Claude Code**. Cela économise le quota de l'abonnement.
La vérification de la matrice de traçabilité fait partie du job `check`.

Vitesse (22 déc. 2026) : chaque test copie la base modèle au lieu de rejouer toutes les migrations (§3, P2-T2c).
Vitesse (19 déc. 2026) : la base PostgreSQL de la CI tourne sans fsync (`just db-fast`, jamais ailleurs que sur une base jetable) ;
les caches Cargo sont écrits par main seulement et relus par les PR ; la compilation de l'image reprend le cache de main
(`just image-cache-in`), mais l'image publiée par `publish` est toujours compilée de zéro.

## 7. Fuzzing (P2-T3)

Un programme (`libFuzzer`, par `cargo-fuzz`) invente des entrées, garde celles qui exécutent du code nouveau et les
modifie encore. Chaque cible vérifie des **propriétés**, écrites une fois dans `fuzz/src/lib.rs` :

| Cible | Code contrôlé | Ce qui doit rester vrai pour toute entrée |
|---|---|---|
| `email` | `mail::parse` | toutes les bornes de `domain::limits`, aucun octet NUL, noms de fichiers sûrs ; fichiers, expéditeur et Message-ID lus à part identiques à l'analyse complète ; rien d'authentifié sans `Authentication-Results`, et un email qui se dit de chez nous est alors suspect |
| `html` | `mail::html`, `mail::html_text` | sortie lue balise par balise : seulement des balises, attributs, styles et adresses permis (ni script, ni `on…`, ni image) ; liens protégés ; sous la limite ; un second nettoyage ne change rien |
| `search` | `domain::search` | normaliser deux fois = une fois ; jamais plus long ; ni voyelle brève, ni tatweel, ni variante d'alif, ni chiffre arabe ; un texte vocalisé se cherche comme le même texte nu |
| `reply_token` | `domain::reply_token`, `mail::reply` | aller-retour exact ; un caractère changé, une autre clé ou aucune clé : refusé ; un jeton accepté est toujours un jeton que nous avons signé |
| `article_html` | `kb::article_html` | page lue balise par balise : seulement les balises et attributs permis, bien emboîtés ; liens `https`, `mailto`, chemin du site ou ancre ; vidéo sous sa seule écriture ; images envoyées et citées seulement ; un second nettoyage ne change rien. Propriété dans `fuzz/src/article.rs`, rejouée et tirée au hasard à chaque PR par `crates/kb/tests/fuzz_corpus.rs`. **Pas encore lancée la nuit** (`fuzz.yml` à compléter, changement de CI) |

- **Lancer** : `cargo install --locked cargo-fuzz@<version de tools.toml>`, puis `just fuzz html 600`. Le Rust nightly daté de
  `fuzz/rust-toolchain.toml` ne sert qu'ici. `fuzz/` est hors du workspace : rien n'en entre dans l'image ni dans `Cargo.lock`.
- **Mêmes versions qu'en production** : `just fuzz-lock`, lancé par `just fuzz`, recopie les versions de `Cargo.lock`. Si
  `fuzz/Cargo.lock` change alors, le committer ; l'oublier ne fausse rien.
- **Corpus** : `fuzz/corpus/<cible>/`, petit et inventé, plus `fixtures/mail`. Jamais un vrai email.
- **Un échec** : corriger d'abord en privé si c'est une faille. Réduire l'entrée (`cd fuzz && cargo fuzz tmin <cible> <fichier>`),
  la ranger dans `fuzz/corpus/<cible>/` avec un nom qui dit le cas, dans la même PR que le correctif : elle est rejouée à chaque PR, à vie.
- **Échec de nuit** : le dépôt est public, donc ses journaux, artefacts et caches aussi. Le workflow ne publie ni l'entrée ni le
  message : seulement la cible, la graine et l'empreinte SHA-256 (ou « erreur d'outil » et le code de sortie s'il n'y a aucun cas). En local, au même commit : `FUZZ_SEED=<graine> just fuzz <cible> 600`,
  après avoir vidé `fuzz/target/corpus/<cible>`. La graine aide sans garantir le même chemin (les tables de hachage de Rust sont
  tirées au hasard) : si rien ne sort, prolonger. Chaque nuit repart du corpus versionné, sans mémoire de la veille.
- **Hors champ** : la fonction SQL `search_normalize` (comparée à la version Rust par `testkit/tests/search_normalize.rs`).

## 8. Essai de charge du 31 déc. 2026 (P2-T56)
En local, données fictives, jamais sur un site en service. Application et PostgreSQL sur 3 cœurs (base : 1 Gio), générateur sur le quatrième ; tâches de fond actives. Pages d'un agent : listes et demandes ouvertes au hasard. Temps en ms, p95.

| Essai | Avant | Après |
|---|---|---|
| 36 000 demandes (2 158 ouvertes), 60 pages/s | 1 828 | 31 |
| Même base, 60 agents sans pause | 1 295 (59 pages/s) | 224 (335 pages/s) |
| 360 000 demandes (21 598 ouvertes), 20 pages/s | 6 600, une page sur deux en erreur 500 | 594, aucune erreur |
| Même base, 60 pages/s | quatre pages sur cinq en erreur 500 | 794, aucune erreur |

Sans correction nécessaire : 200 flux `/events` avec 20 changements par seconde (page relue en 149 ms, aucun refus), 1 000 emails traités en 14 s environ (73 par seconde) pendant que 20 pages/s restent à 36 ms, pages du bot et du formulaire à 600 requêtes/s (1 ms). **Limite connue** : avec 21 600 demandes ouvertes, NFR-2 (300 ms) n'est pas tenue ; ce qui reste est le compteur « En retard » (280 ms par calcul), qui lit toutes les demandes ouvertes. Non mesuré : serveur réel, réseau, envoi par un vrai fournisseur.

**Lectures répétées (P2-T56d, migration 0214)**, PostgreSQL 18, 360 000 demandes et 1,44 million de lignes `outbox`, cache chaud, en ms : âge des annonces (toutes les 5 s) 71 → 0,03 ; mots de passe refusés (toutes les 5 s, plusieurs fois) 53 → 0,3 ; résultats inconnus (chaque minute) 53 → 0,1 ; copies d'images à faire (toutes les 15 s) 9 → 0,06 ; rapport par agent sur quatre semaines 115 → 9. Les quatre index prennent 24 Mio et se créent en moins d'une demi-seconde.

**Dernières lectures (P2-T56e, migration 0217)**, PostgreSQL 18, 360 000 demandes, 720 000 lignes `outbox`, 720 000 emails reçus, cache chaud, en ms : page des boîtes mail 620 → 0,4 (dernier envoi 580, dernier reçu 40) ; demandes d'une étiquette 4 → 0,5 ; rapprochement du registre 39 → 0,4 ; liens de suivi à effacer 67 → 0,3 ; réponses retenues 48 → 0,6. Les index prennent 32 Mio et la migration dure 1,7 s, dont 1,2 pour reprendre les dates d'envoi. Laissée : la liste des emails non traités (37 ms, page d'administration), qu'un index simple ne couvre pas.

Trois pièges : `jit = off` est posé par base, donc une base copiée d'un modèle ne l'a pas ; une requête nommée change de plan après cinq exécutions (`EXPLAIN` d'une requête isolée ne le montre pas, `plan_cache_mode = force_generic_plan` si) ; ne pas compiler pendant une mesure.
