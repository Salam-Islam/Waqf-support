# CLAUDE.md — Waqf Support (sadaqa jariya)

Tu développes l'outil de support d'une association, un Waqf à but non lucratif qui aide les musulmans à connaître
les horaires de prière de leur mosquée. Le support répond aux mosquées et aux fidèles (FR, AR en RTL, EN, et d'autres langues).
**La justesse prime sur la vitesse.** Le propriétaire du projet n'est pas développeur (il est expert en sécurité) :
chaque fin de tâche se termine par une explication simple en 5 lignes maximum.

## Lire avant toute tâche
Lire ce que la tâche touche, pas tout le dossier `docs/` (liste réduite avec l'accord du propriétaire du 9 déc. 2026).
- **Toujours** : la tâche dans `docs/PLAN.md` (tu ne fais **qu'une tâche à la fois**, identifiant `Px-Ty`) et les exigences `F-…` et critères `AC-…` de `docs/SPEC.md` qu'elle cite.
- **La section concernée seulement**, selon le sujet : `docs/ARCHITECTURE.md` et `docs/DATA_MODEL.md` (comment c'est construit ; **Existe** = vérifié dans le code, **Prévu** = pas encore), `docs/EMAIL.md`, `docs/AI.md`, `docs/BOT.md` (bot et son éditeur), `docs/DESIGN.md` (interface), `docs/SECURITY.md`, `docs/TESTING.md`, `docs/VERIFICATION.md`, `docs/OPERATIONS.md`.
- `docs/SCHEMAS.md` : schémas de ce qui existe dans le code. À mettre à jour **dans la même PR** que tout changement qu'il décrit (sa section 12 dit lequel).
- `docs/TRACEABILITY.md` : quelle tâche et quel test couvrent chaque critère `AC-…` (à mettre à jour, pas à relire en entier).
- **Avant de proposer un changement de direction** : `docs/DECISIONS.md` (journal, une ligne par décision : date, décision, raison, qui, référence) et `docs/adr/` (ne contredis pas un ADR sans en proposer un nouveau).
- **Pour découper, relire ou fusionner** : `docs/ARCHITECTE.md` (rôle de l'architecte, qui décide quoi, méthode de relecture et de fusion).

## Stack (figée par ADR)
- Rust stable, édition 2024, workspace. axum, tokio, sqlx (PostgreSQL 18), askama, htmx 4 (SSE prévu, P1-T8c).
- Widget : TypeScript strict, web component sans framework, esbuild, zéro dépendance runtime.
- Crates : `domain` (pur, sans I/O) · `mail` · `store` · `authn` (connexion, sessions) · `web` · `jobs` (tâches de fond) · `render` (copie sûre des images, processus isolé) · `ai` (port du modèle d'IA et masquage, pas encore branché) · `app` (binaire) · `testkit`. `kb` (fichier d'échange du bot ; base de connaissances prévue). Encore vide : `sim`.

## Commandes (via `just`)
- `just check` : fmt + clippy `-D warnings` + nextest (sur un vrai PostgreSQL : chaque requête SQL est exécutée par un test) + cargo-deny. Les requêtes ne sont pas vérifiées à la compilation (pas de macro `query!`). **Doit être vert avant de déclarer fini.**
- `just test-crate <nom>` : tests d'une seule crate (à préférer pendant le travail, c'est plus rapide).
- `just db-up` / `just db-reset` : PostgreSQL de dev (Docker).
- `just mail-up` : serveur IMAP de test (Dovecot) ; `just mail-test` : contrat IMAP rejoué dessus.
- `just kani` : preuves formelles (lent, plutôt en CI) · `just e2e` : Playwright · `just mutants-diff` : test de mutation sur le diff (la CI le lance sur chaque PR).
- Pas encore là : `just sim` (P2-T1) et `just eval` (jeu doré IA, P6-T6).

## Méthode obligatoire
1. Lis la tâche dans `docs/PLAN.md`. Résume-la en moins de 10 lignes, liste les tests d'acceptation que tu vas écrire,
   puis **attends « OK »** seulement si la tâche est irréversible ou publique (production, DNS, dépôt, envoi à de vraies personnes), coûte de l'argent, **affaiblit** une règle de sécurité, ajoute une dépendance directe ou change la CI. Un schéma de base, une règle de sécurité renforcée ou une mise à jour de `docs/` (dont `TRACEABILITY.md`, obligatoire) ne demandent pas d'attendre : décris-les dans la PR.
2. Écris d'abord les tests `ac_<phase>_<tache>_<cas>` (ex. `ac_p0_t5c_stale_version_rejected`, seul format admis) et les propriétés ou preuves demandées. Lance-les et montre qu'ils échouent. Mets à jour `docs/TRACEABILITY.md`.
3. Implémente le minimum pour les faire passer. Pas de fonctionnalité non demandée.
4. `just check` vert. Mets à jour `docs/` si le comportement a changé.
   **Ajoute une ligne à `docs/DECISIONS.md` pour chaque nouvelle décision** prise pendant la tâche (choix de conception, de méthode, de sécurité, de dépendance, décision du propriétaire) : date, décision, raison, qui a décidé, lien vers l'ADR, la PR ou l'issue. Jamais de donnée personnelle, de nom de serveur, d'IP ni de secret.
5. Commit conventionnel (`feat(mail): …`). Résumé final : ce qui a changé, comment le vérifier, les risques, en langage simple.

## Règles de conception (non négociables)
- **Functional core, imperative shell** : `domain::decide(&State, Command, Now) -> Result<Decided, DomainError>` est pur.
  Aucune I/O, aucune horloge, aucun aléa dans `domain`. L'horloge (`Clock`) et l'aléa (`Rng`) sont injectés.
- **Parse, don't validate** : toute entrée externe est convertie en type de domaine à la frontière (newtypes avec constructeur validant).
- **États illégaux non représentables** : enums plutôt que booléens et `Option` combinés. Le statut ne change **que** via la machine à états.
- **Capacités typées** : une action sensible exige un jeton de capacité (`CanReply`, `CanSendEmail`…) que seule la couche d'autorisation peut créer.
- État + événement + outbox **dans la même transaction**. Tout effet externe passe par l'outbox avec une clé d'idempotence.
- Limites explicites partout (constantes dans `domain::limits`). Pas de boucle ni de file sans borne.
- Erreurs : `thiserror` dans les bibliothèques, `anyhow` seulement dans `app`. **Pas d'`unwrap`/`expect`/`panic!` ni d'indexation `v[i]` hors tests** (imposé par `[workspace.lints]` dans `Cargo.toml` ; les exceptions de lints se décident là, une fois, jamais par `#[allow]` local).
  `debug_assert!` est **autorisé** pour vérifier un invariant en build de debug. En production, la violation d'un invariant ne fait **jamais** paniquer : elle renvoie une erreur typée et journalise une alerte (sans donnée personnelle).
- Limites : une constante par limite dans `domain::limits`, tailles en Kio/Mio. Délais : durées écoulées en UTC.
- « Rust ennuyeux » : pas de lifetimes explicites dans `domain`, pas de génériques ou traits sophistiqués, pas de macros maison. `clone()` accepté.

## Interdits
- `unsafe`, `#[allow(...)]` pour faire taire un lint, `#[ignore]` sur un test, baisser un seuil de test, de couverture ou de mutation.
- Ajouter ou mettre à jour une dépendance sans accord explicite. Les crates de `docs/adr/0012-dependances-p0.md` (une fois l'ADR accepté) sont pré-approuvées à la version indiquée. Toute autre proposition donne : nom exact sur crates.io,
  auteur, nombre de téléchargements, licence, date de la version (**au moins 3 jours** d'ancienneté ; **tout de suite** pour le correctif d'une alerte de sécurité publiée sur une version déjà utilisée, après lecture du diff, mêmes propriétaires et publieur, aucun code de build qui sort de `OUT_DIR` ou du réseau : voir `docs/SECURITY.md` §9), et pourquoi la bibliothèque standard ne suffit pas.
- Interpoler du SQL. Afficher du HTML d'email sans `ammonia` + iframe sandbox. Écrire dans les logs du contenu de message, un email, un IP en clair ou un secret.
- Donner à un LLM un outil qui agit (envoyer, modifier, supprimer). Envoyer des tickets bruts dans le contexte d'un LLM. Laisser le bot donner un horaire de prière ou un avis religieux.
- Modifier `.github/workflows/`, `deny.toml`, `docs/SECURITY.md`, `docs/adr/` ou `.claude/` sans demande explicite. Une tâche du PLAN qui cite un de ces fichiers vaut demande explicite **pour le créer ou le modifier comme elle le décrit**, pas au-delà.
- Lire ou écrire des fichiers `.env*`, des clés ou des secrets. Utiliser des données réelles d'utilisateurs dans les tests (fixtures anonymisées uniquement).

## Définition de « terminé »
Tests d'acceptation présents et verts · `just check` vert · aucun `TODO` ni `FIXME` ajouté · docs à jour ·
au plus 400 lignes de code de production (tout ce qui n'est pas test, fixture ou doc), hors `Cargo.lock` (sinon découper la tâche ; le chiffre figure dans la description de la PR, avec le total à titre d'information) · explication non technique fournie · aucun interdit enfreint.

## En cas de doute
Pose une question courte plutôt que de deviner. Si une exigence te paraît fausse ou dangereuse, dis-le et propose mieux.
