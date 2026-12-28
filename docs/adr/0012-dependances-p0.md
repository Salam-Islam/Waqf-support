# ADR 0012 — Liste unique des dépendances de la phase P0

- Statut : accepté (2 décembre 2026, validé en une fois par le propriétaire)
- Contexte : CLAUDE.md exige un accord explicite pour chaque dépendance. P0 en demande une trentaine : les valider une par une bloquerait chaque tâche.
- Décision : les crates ci-dessous sont pré-approuvées, **à la version indiquée** (épinglée dans `Cargo.lock`). Toute crate absente de cette liste,
  ou tout changement de version majeure, reste soumis à l'accord explicite (procédure de CLAUDE.md). Les mises à jour mineures passent par Renovate
  (quarantaine de 7 jours, SECURITY §9). Cette liste devient la liste blanche de `deny.toml`.

Données relevées sur crates.io le 2 décembre 2026. Version = la plus récente publiée **au plus tard le 25 novembre 2026** (7 jours d'ancienneté).
Téléchargements = total depuis la création de la crate. Propriétaires = comptes crates.io qui peuvent publier.

## Dépendances d'exécution

| Crate | Version | Publiée le | Licence | Téléchargements | Propriétaires | Pourquoi la bibliothèque standard ne suffit pas |
|---|---|---|---|---|---|---|
| `axum` | 0.8.9 | 2026-04-14 | MIT | 638 M | carllerche, davidpdrsn, tokio-rs | Serveur HTTP (ADR 0001) |
| `axum-extra` | 0.12.6 | 2026-04-14 | MIT | 65 M | idem | Cookies `__Host-`, extracteurs typés |
| `tokio` | 1.54.1 | 2026-10-21 | MIT | 1 275 M | carllerche, Darksonn, tokio-rs | Exécution asynchrone (réseau, IMAP, SSE) |
| `tower` | 0.5.3 | 2026-01-12 | MIT | 907 M | carllerche, seanmonstar, tower-rs | Middlewares (délais, limites) |
| `tower-http` | 0.7.1 | 2026-08-31 | MIT | 681 M | carllerche, tower-rs | En-têtes de sécurité, compression, fichiers statiques |
| `sqlx` | 0.9.1 | 2026-11-18 | MIT OR Apache-2.0 | 205 M | abonander, mehcode | SQL vérifié à la compilation, migrations (ADR 0002) |
| `askama` | 0.16.1 | 2026-09-04 | MIT OR Apache-2.0 | 66 M | GuillaumeGomez, djc, Kijewski, askama-rs | Templates vérifiés à la compilation (ADR 0003) |
| `askama_web` | 0.16.0 | 2026-04-29 | MIT OR Apache-2.0 | 0,6 M | GuillaumeGomez, Kijewski, askama-rs | **Non utilisé** : remplacé par 10 lignes maison dans `web` (PR #13), car il tirait `syn` 2 en double |
| `serde` | 1.0.228 | 2025-09-27 | MIT OR Apache-2.0 | 1 825 M | dtolnay, serde-rs | Sérialisation (événements JSON, configuration) |
| `serde_json` | 1.0.154 | 2026-10-11 | MIT OR Apache-2.0 | 1 733 M | dtolnay, serde-rs | JSON |
| `thiserror` | 2.0.21 | 2026-09-23 | MIT OR Apache-2.0 | 1 999 M | dtolnay | Erreurs des bibliothèques (CLAUDE.md) |
| `anyhow` | 1.0.105 | 2026-11-23 | MIT OR Apache-2.0 | 1 250 M | dtolnay | Erreurs de `app` uniquement — publiée il y a 9 jours : prendre la précédente si la quarantaine est portée à 14 jours |
| `uuid` | 1.29.3 | 2026-11-17 | Apache-2.0 OR MIT | 1 062 M | KodrAus | UUIDv7 (identifiants, Message-ID) |
| `time` | 0.3.55 | 2026-08-01 | MIT OR Apache-2.0 | 1 144 M | jhpratt | Horodatages UTC, durées (sans fuseau implicite) |
| `tracing` | 0.1.44 | 2025-12-18 | MIT | 1 126 M | carllerche, hawkw, tokio-rs | Journaux structurés |
| `tracing-subscriber` | 0.3.23 | 2026-03-13 | MIT | 800 M | hawkw, davidbarsky, tokio-rs | Sortie JSON des journaux |
| `webauthn-rs` | 0.6.2 | 2026-10-31 | MPL-2.0 | 10 M | Firstyear, agrinman, micolous, yaleman (kanidm) | Passkeys (ADR 0008) ; ne jamais réimplémenter WebAuthn. Vérifié en P0-T8a (2 déc. 2026) : **pas d'OpenSSL** en 0.6.2 (cryptographie en pur Rust, RustCrypto via `crypto-glue` 0.2.3), utilisé sans la fonction par défaut `attestation`. Environ 130 dépendances transitives ; 5 exceptions de doublons internes dans `deny.toml` (base64 0.21 et 0.23, thiserror et thiserror-impl 1, synstructure 0.13). **Risque signalé** : `kbkdf` 0.1.0-rc.1 (version candidate, tirée par `crypto-glue`) |
| `sha2` | 0.11.1 | 2026-10-12 | MIT OR Apache-2.0 | 1 342 M | tarcieri, newpavlov, RustCrypto | SHA-256 (jetons hachés, blobs, audit, codes de récupération) |
| `hmac` | 0.13.0 | 2026-03-29 | MIT OR Apache-2.0 | 823 M | newpavlov, RustCrypto | Adresse de réponse signée, IP hachées |
| `subtle` | 2.6.1 | 2024-06-24 | BSD-3-Clause | 943 M | isislovecruft, dalek-cryptography | Comparaisons en temps constant |
| `getrandom` | 0.4.3 | 2026-06-17 | MIT OR Apache-2.0 | 2 834 M | dhardy, rust-random | Aléa du système (`OsRng`) ; préféré à `rand` complet |
| `data-encoding` | 2.11.1 | 2026-08-03 | MIT | 573 M | ia0 | Base32 (adresse de réponse), hexadécimal |
| `fluent-bundle` | 0.16.0 | 2025-05-22 | Apache-2.0 OR MIT | 27 M | projectfluent (zbraniecki…) | Traductions `.ftl` (NFR-5) |
| `unic-langid` | 0.9.6 | 2025-05-09 | MIT OR Apache-2.0 | 34 M | Manishearth, zbraniecki | Identifiants de langue pour Fluent |
| `toml` | 1.2.3 | 2026-11-25 | MIT OR Apache-2.0 | 1 225 M | epage, toml-rs | Lecture de `config.toml`. **Changée le 2 décembre 2026** (décision du propriétaire, PR #10) : 0.9.8 → 1.2.3, version déjà tirée par `trybuild` ; une seule version de `toml` et de `winnow` dans le graphe, donc aucune exception `deny.toml` |
| `url` | 2.5.9 | 2026-11-20 | MIT OR Apache-2.0 | 1 142 M | SimonSapin, seanmonstar, servo | Vérification d'`Origin`, URLs de la liste blanche |

`argon2` n'est **plus** nécessaire : les codes de récupération sont des secrets aléatoires de forte entropie, hachés en SHA-256 (SECURITY §3).
`rand` n'est pas retenu : `getrandom` suffit en production, et `SeededRng` (tests) est écrit dans `testkit`.

Ajoutée le 28 décembre 2026 (accord du propriétaire, P2-T13d) :

| Crate | Version | Publiée le | Licence | Téléchargements | Propriétaires | Pourquoi la bibliothèque standard ne suffit pas |
|---|---|---|---|---|---|---|
| `rustix` | 1.1.6 | 2026-10-27 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | 1 670 M | sunfishcode | Place libre du disque (`statvfs`) avant et pendant une copie complète ; déjà tirée par les outils de test, fonctions `fs` et `std` seules |

## Dépendances de test uniquement (`[dev-dependencies]`)

| Crate | Version | Publiée le | Licence | Téléchargements | Propriétaires | Usage |
|---|---|---|---|---|---|---|
| `proptest` | 1.12.0 | 2026-10-10 | MIT OR Apache-2.0 | 268 M | Centril, AltSysrq, proptest-rs | Tests de propriétés |
| `proptest-state-machine` | 0.9.0 | 2026-10-10 | MIT OR Apache-2.0 | 4 M | rex-remind101, proptest-rs | Tests basés sur un modèle (VERIFICATION §3) |
| `insta` | 1.49.0 | 2026-10-03 | Apache-2.0 | 140 M | mitsuhiko, max-sixty | Snapshots |
| `trybuild` | 1.0.125 | 2026-11-16 | MIT OR Apache-2.0 | 86 M | dtolnay | Preuve qu'une capacité ne se construit pas hors d'`authz` (P0-T4) |

## Outils hors Rust (ajouté le 2 décembre 2026, accord du propriétaire)

| Paquet npm | Version | Publiée le | Licence | Propriétaires | Pourquoi |
|---|---|---|---|---|---|
| `@playwright/test` | 1.65.1 | 2026-11-13 | Apache-2.0 | Microsoft (pavelfeldman, yurys, dgozman-ms…) | Tests bout en bout exigés par TESTING.md (Chromium ; passkeys par authentificateur virtuel en P0-T8) |

Conditions : version exacte (ni `^` ni `~`) et `package-lock.json` versionné ; `e2e/.npmrc` avec `ignore-scripts=true` et `save-exact=true` ;
installation uniquement par `npm ci --ignore-scripts`, Chromium installé explicitement (`npx playwright install chromium`), téléchargé par Playwright hors de `package-lock.json` ; aucune autre dépendance npm
sans accord ; quarantaine de 7 jours comme pour cargo (Renovate) ; Playwright reste dans `e2e/` et n'entre jamais dans l'image de production.

## Outils (installés en CI, pas des dépendances du code)
`just`, `cargo-nextest`, `cargo-deny`, `sqlx-cli`, `cargo-kani`, `gitleaks`, `cargo-llvm-cov`, `cargo-mutants`, `cargo-audit`.
Leurs versions sont épinglées dans `.github/workflows/` (installation par somme de contrôle ou action épinglée par SHA) en P0-T1.

## Conséquences
- Une seule validation pour démarrer P0. Les phases suivantes (P1 : `async-imap`, `mail-parser`, `mail-auth`, `lettre`, `ammonia`…) feront chacune l'objet d'un ADR de ce type.
- Les dépendances transitives ne sont pas listées ici ; `cargo-deny` vérifie leurs licences et leurs sources.
