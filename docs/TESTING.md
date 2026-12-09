# TESTING — stratégie de tests

Principe : **une exigence non testée n'existe pas.** Chaque `AC-…` de SPEC.md correspond à au moins un test nommé
`ac_<phase>_<tache>_<cas>` (ex. `ac_p1_t5_reply_to_closed_creates_new`) ou à une preuve listée dans VERIFICATION.md.
La correspondance exigence → tâche → test est tenue dans `TRACEABILITY.md` ; un script de CI (`ac_p0_t1_traceability_complete`) vérifie que chaque `AC-…` y figure
et que chaque test cité pour une tâche terminée existe dans le code.

## 1. Les couches (forme « trophée » : beaucoup d'intégration réaliste, un cœur couvert par des propriétés)

| Couche | Outil | Où | Quand |
|---|---|---|---|
| Types | compilateur, clippy `-D warnings` (+ `clippy::pedantic` sur `domain`) | tout | chaque build |
| Unitaires et propriétés | `proptest`, `proptest-state-machine` | `domain`, `mail`, `ai::verify`, `kb` | `just check` |
| Snapshots | `insta` | emails sortants, HTML nettoyé, prompts, rendus de templates | `just check` |
| Intégration base | `sqlx::test` (base jetable par test) sur un vrai PostgreSQL 18 | `store`, `app` | `just check` (`just test` démarre le PostgreSQL 18 de `deploy/dev/compose.yaml`, en CI comme en local) |
| Image Docker | `docker` piloté par les tests `ac_p0_t9a_*` (profil nextest `image`, exclu du profil par défaut) | `testkit` (`tests/image.rs`) | CI (job `image`) + `just image` |
| Intégration email | Dovecot (IMAP réel ; profil nextest `mail`) + Mailpit (envoi, P1-T9), via Docker | `mail` | CI (job `image`) + `just mail-test` |
| Corpus email | `fixtures/mail/*.eml` + `expected.json` | `mail` | `just check` |
| Simulation déterministe | crate `sim` | système complet en mémoire | 200 graines en CI, 1 000 par nuit (10 000 quand le dépôt sera public) |
| Preuves bornées | Kani | `domain` | CI (job séparé) + nuit |
| Fuzzing | `cargo-fuzz` (libFuzzer) | parseurs email, nettoyage HTML, normalisation, parseur de l'arbre, contrat IA | 10 min par cible chaque nuit ; corpus versionné |
| Mutation | `cargo-mutants` | `domain`, `mail::thread`, `ai::verify` | chaque semaine (sur PR seulement quand le dépôt sera public) |
| Bout en bout | Playwright (Chromium, Firefox, WebKit ; tests de passkeys sous **Chromium seulement**, seul navigateur doté de l'authentificateur WebAuthn virtuel) | inbox, widget, centre d'aide | CI sur PR |
| Accessibilité | `@axe-core/playwright` | 5 écrans agent + widget + centre d'aide | CI |
| Performance | `k6` ou `oha` sur le staging | widget, inbox | avant bascule, puis mensuel |
| Évaluation IA | harnais `eval` | `ai` | voir AI.md §7 |
| Sécurité | ZAP baseline, `cargo-audit`, `cargo-deny`, `gitleaks`, Trivy | tout | CI + nuit |

## 2. Seuils (bloquants en CI)

| Mesure | Seuil |
|---|---|
| Tests | 100 % verts, aucun `#[ignore]` (vérifié par grep) |
| Mutation (mutants survivants non justifiés) | `domain` ≥ 90 % tués ; `mail::thread`, `ai::verify` ≥ 85 % |
| Couverture de lignes (indicative, `cargo-llvm-cov`) | `domain` ≥ 95 %, global ≥ 80 % |
| Corpus email | 100 % des fils et classifications attendus |
| Simulation | 0 violation d'invariant sur les graines de CI |
| Kani | toutes les preuves `#[kani::proof]` vérifiées |
| Widget | ≤ 30 Ko gzip |
| Lighthouse (centre d'aide) | SEO ≥ 95, accessibilité ≥ 95 |
| Durée de `just check` en CI | ≤ 10 min (sinon découper les jobs) |

## 3. Conventions
- Nom des tests : `ac_<phase>_<tache>_<cas>` pour l'acceptation (`ac_p0_t5c_stale_version_rejected` : phase `p0`, tâche `t5c`, cas `stale_version_rejected` ; c'est le **seul** format), `prop_<invariant>` pour les propriétés, `kani_<propriete>` pour les preuves.
- Un test = un comportement. Données construites par des **builders** de `testkit` (`ConversationBuilder::open().with_messages(3)…`).
- Horloge et aléa toujours injectés (`FakeClock`, `SeededRng`) : **aucun test ne dépend de l'heure réelle ni du hasard non contrôlé**.
- Aucune donnée réelle : les fixtures sont anonymisées par un script versionné (`tools/anonymize-eml`) qui remplace noms, emails, téléphones et IP.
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
| `prop_ack_never_echoes_input` | L'accusé de réception ne contient aucune sous-chaîne de ≥ 8 caractères du message entrant |
| `prop_bot_tree_human_exit` | Depuis tout nœud d'un arbre valide, une issue humaine est atteignable en ≤ 3 étapes |
| `prop_verify_rejects_fake_quotes` | Toute citation qui n'est pas une sous-chaîne de la source fait échouer V3 |
| `prop_time_guard` | Toute sortie contenant une heure absente des citations est bloquée (V5) |
| `prop_redact_reversible_and_complete` | Après masquage, aucun email ni téléphone du corpus de test ne subsiste ; la réinjection redonne l'original |

## 5. Tests bout en bout indispensables (Playwright)
1. Invitation → enrôlement passkey → connexion → déconnexion.
2. Email entrant (via Stalwart) → apparaît dans l'inbox → réponse → l'email reçu par le « client » est bien threadé → réponse du client → même conversation.
3. Collision : deux navigateurs, deux agents, réponses simultanées → 1 envoi, 1 avertissement, brouillon conservé.
4. Note interne avec mention → notification → jamais visible dans l'email ni sur la page de suivi.
5. Widget en arabe (RTL) : recherche → bot → formulaire → lien de suivi → réponse de l'agent visible → réponse du client.
6. Demande de changement d'administrateur : le bot ne donne que le lien vers la procédure officielle (F-SENSITIVE-3).
7. Effacement RGPD : plus aucune trace recherchable.
8. Bulletin publié → visible dans le widget en moins de 60 s.

## 6. CI (GitHub Actions)

```
pr:        fmt → clippy → nextest (unit + intégration sur le PostgreSQL de `deploy/dev/compose.yaml` : le SQL est vérifié par ces tests, pas à la compilation) → deny/audit → gitleaks
           → corpus email → sim (200 graines) → kani (job parallèle) → build widget (taille) → e2e (Playwright) → image + SBOM + Trivy
main:      idem + signature cosign + déploiement automatique en staging
nightly:   sim 10 000 graines (1 000 tant que le dépôt est privé) · fuzz 10 min/cible · mutants (domain, mail::thread, ai::verify) · eval IA complète (si budget) · ZAP baseline
release:   tag → approbation manuelle → production → tests de fumée → retour arrière automatique si échec
```

Les jobs lourds (Kani, mutation, fuzzing, simulation longue) tournent **en CI, pas dans la session Claude Code**. Cela économise le quota de l'abonnement.

**Tant que le dépôt est privé** (minutes GitHub Actions limitées), les jobs lourds tournent en version réduite :
- Kani : seulement sur les crates modifiées par la PR (en pratique `domain`) ;
- mutation : hebdomadaire, plus sur chaque PR ;
- simulation : 200 graines par PR, **1 000** par nuit ;
- fuzzing : 2 min par cible et par nuit ; Playwright : Chromium sur PR, Firefox et WebKit la nuit.
Le passage au régime complet (tableau ci-dessus) se fait quand le dépôt devient public, sans autre changement.
La vérification de la matrice de traçabilité fait partie de la ligne `pr`.
