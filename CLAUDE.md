# CLAUDE.md — Waqf Support (sadaqa jariya)

Outil de support d'un Waqf à but non lucratif qui aide les musulmans à connaître les horaires de prière de leur mosquée.
Le support répond aux mosquées et aux fidèles (FR, AR en RTL, EN, autres langues). **La justesse prime sur la vitesse.**
Le propriétaire n'est pas développeur (expert en sécurité) : chaque tâche finit par une explication simple de 5 lignes au plus.

## Lire avant toute tâche (seulement ce que la tâche touche ; accord du propriétaire du 9 déc. 2026)
- `docs/PLAN.md`, `docs/TRACEABILITY.md` et `docs/DECISIONS.md` pèsent chacun plus de 250 Ko : **chercher par `grep -n` puis lire les lignes utiles, jamais en entier**.
- **Toujours** : la tâche dans `docs/PLAN.md` (**une seule par branche et par PR**, identifiant `Px-Ty`) et les `F-…` et `AC-…` de `docs/SPEC.md` qu'elle cite.
- **Section concernée seulement** : `docs/ARCHITECTURE.md` et `docs/DATA_MODEL.md` (**Existe** = vérifié dans le code, **Prévu** = pas encore), `docs/EMAIL.md`, `docs/AI.md`, `docs/BOT.md` (bot et éditeur), `docs/DESIGN.md` (interface), `docs/SECURITY.md`, `docs/TESTING.md`, `docs/VERIFICATION.md`, `docs/OPERATIONS.md`.
- `docs/SCHEMAS.md` décrit ce qui existe : à mettre à jour **dans la même PR** que le changement décrit (sa section 12 dit lequel).
- `docs/TRACEABILITY.md` : tâche et test de chaque `AC-…` (à mettre à jour).
- **Avant un changement de direction** : `docs/decisions/` (un fichier par décision), `docs/DECISIONS.md` (avant le 2 janv. 2027, **figé** : ne rien y ajouter) et `docs/adr/` (pas de contradiction sans nouvel ADR).
- **Pour découper, relire ou fusionner** : `docs/ARCHITECTE.md` (rôle de l'architecte, qui décide quoi, relecture, fusion).

## Stack (figée par ADR)
Rust stable, édition 2024, workspace ; axum, tokio, sqlx (PostgreSQL 18), askama, htmx 4 (flux SSE `/events`).
Navigateur : JavaScript simple et court, servi tel quel (ni TypeScript, ni construction, ni paquet npm ; ADR 0024). Formulaire du site : page rendue par Rust dans un cadre (iframe), ouverte par un petit script.
Crates : `domain` (pur, sans I/O) · `mail` · `store` · `authn` (connexion, sessions) · `web` · `jobs` (tâches de fond) · `render` (copie sûre des images, processus isolé) · `ai` (port du modèle et masquage ; éteinte par défaut) · `relay` (sortie vers les services d'IA, liste fermée) · `app` (binaire) · `testkit` · `kb` (fichier d'échange du bot, rendu des articles) · `sim` (simulation déterministe : `MemoryRepo`, simulateur à graine).

## Commandes (`just`)
- `just check` : fmt + clippy `-D warnings` + nextest sur un vrai PostgreSQL (chaque requête SQL est exécutée par un test ; pas de `query!` : les requêtes SQL ne sont pas vérifiées à la compilation) + cargo-deny. **Vert avant de déclarer fini.**
- `just test-crate <nom>` : une crate (plus rapide pendant le travail). `just db-up` / `just db-reset` : PostgreSQL de dev (Docker).
- `just mail-up` : IMAP de test (Dovecot) ; `just mail-test` : contrat IMAP rejoué dessus. `just kani` : preuves (lent, plutôt CI) · `just e2e` : Playwright · `just mutants-diff` : mutation sur le diff (CI sur chaque PR).
- `just sim SEED=…` : rejoue une graine de la simulation (P2-T1b). Pas encore là : `just eval` (jeu doré IA, P6-T6).
- Hooks de `.claude/settings.json` : rustfmt après chaque modification d'un `.rs` ; en fin de tour, clippy `-D warnings` si la branche change du Rust par rapport à `origin/main` (une fois par état du code ; pas de seconde alerte dans le même tour). Silencieux quand tout va bien ; leur message d'erreur est à corriger. Ils ne remplacent pas `just check`.

## Méthode obligatoire
1. Lis la tâche, résume-la en moins de 10 lignes, liste les tests d'acceptation prévus. **Attends « OK »** seulement si la tâche est irréversible ou publique (production, DNS, dépôt, envoi à de vraies personnes), coûte de l'argent, **affaiblit** une règle de sécurité, ajoute une dépendance directe ou change la CI. Pas d'attente (décrire dans la PR) pour un schéma de base, une règle de sécurité renforcée ou une mise à jour de `docs/` (dont `TRACEABILITY.md`, obligatoire).
2. Tests d'abord, nommés `ac_<phase>_<tache>_<cas>` (ex. `ac_p0_t5c_stale_version_rejected`, seul format admis), avec les propriétés ou preuves demandées ; les lancer et montrer qu'ils échouent. Mettre à jour `docs/TRACEABILITY.md`.
3. Implémenter le minimum pour les faire passer. Pas de fonctionnalité non demandée.
4. `just check` vert ; `docs/` à jour si le comportement change. **Un fichier `docs/decisions/AAAA-MM-JJ-<tâche>-<sujet>.md` par nouvelle décision** (conception, méthode, sécurité, dépendance, choix du propriétaire), au format de son `README.md` : sujet, raison, qui, lien ADR/PR/issue. Jamais de donnée personnelle, nom de serveur, IP ni secret.
5. Commit conventionnel (`feat(mail): …`). Résumé final simple : ce qui a changé, comment le vérifier, les risques.

## Règles de conception (non négociables)
- **Functional core, imperative shell** : `domain::decide(&State, Command, Now) -> Result<Decided, DomainError>` est pur. Ni I/O, ni horloge, ni aléa dans `domain` : `Clock` et `Rng` sont injectés.
- **Parse, don't validate** : toute entrée externe devient un type de domaine à la frontière (newtypes à constructeur validant).
- **États illégaux non représentables** : enums plutôt que booléens et `Option` combinés. Le statut ne change **que** par la machine à états.
- **Capacités typées** : une action sensible exige un jeton (`CanReply`, `CanSendEmail`…) que seule la couche d'autorisation peut créer.
- État + événement + outbox **dans la même transaction**. Tout effet externe passe par l'outbox avec une clé d'idempotence.
- **Réglable par l'organisation** (ADR 0028) : si deux organisations peuvent vouloir deux valeurs, c'est un réglage à l'écran (défaut sûr, bornes, droit, journal, sans redémarrer), ni constante ni clé de `config.toml` ; tout parcours marche pour une personne seule. Les protections, elles, restent en dur.
- **IA toujours branchable** (ADR 0030, impératif du propriétaire) : toute fonction d'IA (texte, voix, recherche, autre) passe par un port et un format standard (celui d'OpenAI s'il existe) ; serveur local, serveur dédié ou API externe = un réglage par fonction, jamais du code propre à un fournisseur ni un modèle chargé dans l'application. Ce qui masque reste chez nous ; vers un tiers, ADR 0025 et 0026 ; la voix ne se masque pas (ADR 0021).
- Limites explicites partout : une constante par limite dans `domain::limits`, tailles en Kio/Mio ; délais en durées écoulées UTC. Ni boucle ni file sans borne.
- Erreurs : `thiserror` dans les bibliothèques, `anyhow` seulement dans `app`. **Ni `unwrap`/`expect`/`panic!` ni indexation `v[i]` hors tests** (imposé par `[workspace.lints]` de `Cargo.toml` ; exceptions décidées là, une fois, jamais par `#[allow]` local). `debug_assert!` est **autorisé** pour un invariant en debug ; en production, un invariant violé ne panique **jamais** : erreur typée et alerte journalisée (sans donnée personnelle).
- « Rust ennuyeux » : pas de lifetimes explicites dans `domain`, ni génériques ou traits sophistiqués, ni macros maison. `clone()` accepté.

## Interdits
- `unsafe`, `#[allow(...)]` pour faire taire un lint, `#[ignore]` sur un test, baisser un seuil de test, de couverture ou de mutation.
- Ajouter ou mettre à jour une dépendance sans accord explicite. Les crates de `docs/adr/0012-dependances-p0.md` (une fois l'ADR accepté) sont pré-approuvées à la version indiquée. Toute autre proposition donne : nom exact sur crates.io, auteur, téléchargements, licence, date de version (**au moins 3 jours** ; **tout de suite** pour le correctif d'une alerte de sécurité publiée sur une version déjà utilisée, après lecture du diff, mêmes propriétaires et publieur, aucun code de build qui sort de `OUT_DIR` ou touche le réseau : `docs/SECURITY.md` §9), et pourquoi la bibliothèque standard ne suffit pas.
- Interpoler du SQL. Afficher du HTML d'email sans `ammonia` + iframe sandbox. Journaliser un contenu de message, un email, un IP en clair ou un secret.
- Donner à un LLM un outil qui agit (envoyer, modifier, supprimer). Mettre des tickets bruts dans le contexte d'un LLM. Laisser le bot donner un horaire de prière ou un avis religieux.
- Modifier `.github/workflows/`, `deny.toml`, `docs/SECURITY.md`, `docs/adr/` ou `.claude/` sans demande explicite. Une tâche du PLAN qui cite un de ces fichiers vaut demande **pour le créer ou le modifier comme elle le décrit**, pas au-delà.
- Lire ou écrire des `.env*`, des clés ou des secrets. Utiliser des données réelles d'utilisateurs dans les tests (fixtures anonymisées seulement).

## Définition de « terminé »
Tests d'acceptation présents et verts · `just check` vert · aucun `TODO`/`FIXME` ajouté · docs à jour · 400 lignes de code de production visées, jusqu'à environ 600 si le changement forme un tout, raison dans la PR (hors test, fixture, doc et `Cargo.lock` ; au-delà, découper ; chiffre dans la PR, total pour information) · explication non technique fournie · aucun interdit enfreint.

## En cas de doute
Question courte plutôt que deviner. Une exigence te paraît fausse ou dangereuse : dis-le et propose mieux.
