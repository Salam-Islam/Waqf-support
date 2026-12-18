# ADR 0017 — TLS sortant : aws-lc-rs à la place de ring, échange de clés post-quantique

- Statut : accepté (16 décembre 2026, choix du propriétaire sur carte, après la veille du 15 décembre).
- Remplace : le choix de `ring` de l'ADR 0015 (TLS de l'IMAP et du SMTP). Le reste de l'ADR 0015 est inchangé.

## Contexte

Le TLS public (navigateurs vers le serveur) est tenu par Caddy, écrit en Go : il n'est pas concerné. rustls ne sert qu'aux connexions
**sortantes** vers la boîte mail de l'association (IMAP pour lire, SMTP pour répondre).

Début décembre 2026, l'écosystème a déclaré `ring` obsolète :
- rustls 0.23.48 (3 déc.) préfère toujours l'échange de clés post-quantique et déclare le fournisseur `ring` obsolète, faute d'algorithme
  post-quantique ; la mise à jour de rustls (PR 81 de Renovate) restait rouge pour cette raison ;
- billet de la Rust Foundation du 4 déc. 2026 : passer à `aws-lc-rs` (défaut de rustls) ou à `rustls-graviola` ;
- ureq 3.6.0 (5 déc.) a pris `aws-lc-rs` par défaut.

Le risque visé est « enregistrer aujourd'hui, déchiffrer plus tard » : un trafic chiffré capté maintenant pourrait être lu par un futur
ordinateur quantique. Aucune faille connue ne touche `ring` 0.17.14 aujourd'hui.

## Options

| Option | Pour | Contre |
|---|---|---|
| `aws-lc-rs` 1.20.0 | Défaut de rustls, maintenu par AWS (propriétaires : équipe aws-lc-rs), environ 380 millions de téléchargements, post-quantique (X25519MLKEM768) | Bibliothèque C AWS-LC compilée dans l'image (temps de compilation, plus de code C) |
| `rustls-graviola` | Facile à compiler, x86-64 et ARM 64 (nos deux cibles) | Jeune, hors de l'équipe rustls |
| Garder `ring` | Rien à changer | Pas de post-quantique, rustls bloquée en 0.23.46 |

## Décision

`aws-lc-rs`, choisi par le propriétaire le 16 décembre 2026.

- `crates/mail` : `rustls` 0.23.49 avec `aws-lc-rs` et `prefer-post-quantum` ; `tokio-rustls` et `lettre` avec `aws-lc-rs`.
  `mail::imap::tls_with_roots` installe `rustls::crypto::aws_lc_rs::default_provider()`.
- Premier groupe proposé au serveur : X25519MLKEM768 ; X25519 reste en repli pour un serveur qui ne le connaît pas.
- Crates nouvelles (indirectes) : `aws-lc-rs` 1.20.0 (12 déc. 2026), `aws-lc-sys` 0.48.0 (12 déc.), `cmake` 0.1.58 (26 mars, compilation
  seulement), `jobserver` 0.1.35 (6 juil., compilation seulement), `dunce` 1.0.5 (août 2024, compilation seulement). Toutes ont plus de
  3 jours. Licences : ISC, Apache-2.0, MIT, BSD-3-Clause (et choix multiples dont un est admis), toutes dans `deny.toml`.
- `ring` n'est plus compilé. Il reste écrit dans `Cargo.lock` comme dépendance optionnelle de `rustls-webpki` (jamais activée). Les deux
  exceptions de doublons qui lui étaient propres (`getrandom@0.2`, `windows-sys@0.52`) sont retirées de `deny.toml`.
- La bibliothèque standard ne suffit pas : Rust n'a pas de TLS ni de cryptographie dans `std`.

## Conséquences

- Tests : `ac_p1_t1b_tls_prefers_post_quantum` (premier groupe X25519MLKEM768), `ac_p1_t1b_no_ring_in_binary` (arbre compilé du binaire
  sans `ring`, avec `aws-lc-rs`).
- Compilation : `aws-lc-sys` se construit avec le compilateur C seul (essai du 16 déc. avec `cmake` rendu introuvable : réussite). L'image
  de compilation (`rust:…-trixie`) a déjà `gcc`.
- Un serveur de messagerie qui refuse le groupe hybride répond avec X25519 : aucune perte de compatibilité attendue (déduit, non testé
  contre Gmail ; le test de contrat Dovecot de la CI le vérifie pour Dovecot).
- Suivi : les alertes RustSec d'`aws-lc-rs` et `aws-lc-sys` passent par `cargo deny` comme les autres crates.
