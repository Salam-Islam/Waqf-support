# ADR 0015 — Dépendances de la phase P1 (email)

- Statut : accepté (4 décembre 2026, 08:08 UTC). Bello a validé l'option « Oui, sans mail-auth », puis, à 08:13 UTC, les cinq exceptions
  de doublons du §2 et l'étape `just mail-test` de la CI, et à 08:46 UTC `futures-util` en dépendance directe.
- Données relevées sur crates.io le 4 décembre 2026. Règle des 7 jours : version publiée **au plus tard le 27 novembre 2026**.
- Méthode : les cinq crates ont été ajoutées à une copie jetable du dépôt (`cargo update`, `cargo tree -d`), puis chaque crate
  transitive **nouvelle** (127) a été vérifiée sur l'API crates.io (date, licence). Avis RustSec vérifiés sur `rustsec/advisory-db`.

## 1. Les cinq crates demandées

| Crate | Version retenue | Publiée le | Licence | Téléchargements | Propriétaires | Pourquoi la bibliothèque standard ne suffit pas |
|---|---|---|---|---|---|---|
| `async-imap` | 0.12.0 | 2026-09-30 | MIT OR Apache-2.0 | 2,6 M | dignifiedquire, link2xt (équipe Delta Chat) | Protocole IMAP4rev1/rev2 (IDLE, UID FETCH, UIDVALIDITY) : des centaines de pages de RFC, analyseur de réponses (`imap-proto`) éprouvé par Delta Chat |
| `mail-parser` | 1.0.2 | 2026-11-23 | Apache-2.0 OR MIT | 7,1 M | mdecimus (Stalwart Labs) | MIME (RFC 5322, 2045-2049, 2047, 2231), jeux de caractères dont Windows-1256 et ISO-8859-6 (fonction `full_encoding`, via `encoding_rs`) ; testé sur des millions d'emails par le serveur Stalwart |
| `mail-auth` | 0.16.0 (voir §3) | 2026-11-22 | Apache-2.0 OR MIT | 0,8 M | mdecimus (Stalwart Labs) | SPF, DKIM, DMARC, ARC : cryptographie RSA/Ed25519 et requêtes DNS |
| `lettre` | 0.11.24 | 2026-11-17 | MIT | 27 M | amousset, équipe lettre | Client SMTP (STARTTLS, AUTH, pipelining) et construction MIME des réponses |
| `ammonia` | 4.2.5 | 2026-11-13 | MIT OR Apache-2.0 | 24 M | notriddle, équipe rust-ammonia | Nettoyage HTML par liste blanche sur un vrai parseur HTML5 (`html5ever`, Servo) ; exigé par CLAUDE.md pour tout HTML d'email |

Versions plus récentes **écartées** (moins de 7 jours) : mail-parser 1.0.3 et 1.0.4, mail-auth 0.16.1 et 0.17.0, lettre 0.11.25.
Aucun avis RustSec ouvert sur ces cinq crates, ni sur `imap-proto`, `hickory-resolver`, `stop-token`, `rustls`, `ring`.

Fonctions minimales prévues :
- `async-imap` : `default-features = false, features = ["runtime-tokio"]` (le défaut tire async-std, inutile).
- `mail-parser` : `features = ["full_encoding"]`.
- `lettre` : `default-features = false, features = ["smtp-transport", "builder", "tokio1-rustls", "ring", "rustls-native-certs"]` (le défaut tire OpenSSL via native-tls ; nom exact de la fonction des autorités du système à confirmer en T1b).
- `ammonia` : défaut.

## 2. Dépendances qui viennent avec (à approuver aussi)

`async-imap` ne fait pas de TLS lui-même. Il faut une pile TLS, partagée par IMAP et SMTP :

| Crate | Version | Publiée le | Licence | Propriétaires | Rôle |
|---|---|---|---|---|---|
| `tokio-rustls` | 0.26.6 | 2026-09-28 | MIT OR Apache-2.0 | quininer, djc, équipe rustls | TLS pour tokio (IMAP 993, SMTP 465/587) |
| `rustls` | 0.23.46 | 2026-10-14 | Apache-2.0 OR ISC OR MIT | ctz, djc, équipe rustls | TLS 1.2/1.3 en Rust. **Épinglée** : la 0.23.47 (2 déc.) et la 0.23.48 (3 déc.) sont trop récentes : `cargo update --precise 0.23.46` |
| `ring` | 0.17.14 | 2025-03-11 | Apache-2.0 AND ISC | briansmith (maintenu par l'équipe rustls) | Cryptographie de rustls. Contient du C et de l'assembleur (issus de BoringSSL), compilés avec `cc` seulement |
| `futures-util` | 0.3.34 | 2026-08-11 | MIT OR Apache-2.0 | équipe rust-lang | Lire les réponses d'async-imap (des `Stream`), en direct dans `mail`. Déjà dans `Cargo.lock` (async-imap, sqlx) : aucune crate ajoutée |
| `rustls-native-certs` | 0.8.5 | 2026-10-13 | Apache-2.0 OR ISC OR MIT | ctz, djc, équipe rustls | Autorités de certification du système (`/etc/ssl/certs`, présent dans l'image distroless) |

Recommandation : **`rustls-native-certs` plutôt que `webpki-roots`**. `webpki-roots` 1.0.12 est sous licence `CDLA-Permissive-2.0`,
absente de la liste de `deny.toml` (il faudrait l'ajouter, donc l'accord de Bello) ; les autorités du système suivent les mises à jour de l'image.
Pour les tests avec Dovecot (certificat de test), on ajoute une autorité de test au magasin, jamais `danger_accept_invalid_certs`.

Autres transitives notables : `imap-proto` 0.17.0, `nom` 8 (déjà présent en 7 via webauthn-rs), `chrono` (dates IMAP), `stop-token` 0.7.0
(ancienne, 2022), `html5ever` 0.40.1, `cssparser` 0.38.0, `string_cache`, `phf`, `encoding_rs` 0.8.44. Environ 127 crates nouvelles avec mail-auth en
« rust-crypto », une soixantaine sans mail-auth (§3).

Doublons ajoutés à `deny.toml` en P1-T1b (exceptions nommées et datées). Ils sont inévitables sans changer de bibliothèque, et la résolution
réelle sur la branche de T1b en a montré cinq, et non deux :
- `async-channel@1` et `event-listener@2` : tirés par `stop-token` 0.7 (async-imap) ; le reste utilise async-channel 2 et event-listener 5.
- `getrandom@0.2` et `windows-sys@0.52` : internes à `ring` 0.17.14 (le reste utilise getrandom 0.4 et windows-sys 0.61). windows-sys n'est jamais
  compilée sous Linux.
- `nom@7` : webauthn-rs (ADR 0012) utilise nom 7, et `imap-proto` 0.17 nom 8.
- `thiserror@1` : déjà en exception (webauthn-rs) ; async-imap l'utilise aussi.

Tests sur un vrai serveur IMAP : **Dovecot** 2.4.4 (`deploy/dev/compose.mail.yaml`, épinglé par digest), réglé par un fichier, plutôt que Stalwart
1.x, qui démarre en « mode d'amorçage » et se configure par son interface web. Cela ne change aucune dépendance du code.

## 3. Le cas `mail-auth` : non retenu

Constat technique :
- **SPF ne se vérifie bien qu'au moment de la réception SMTP**, avec l'adresse IP qui se connecte. Nous lisons la boîte **après** coup, par IMAP :
  l'IP n'est plus connue que par les en-têtes `Received`, faciles à falsifier. Rejouer SPF et DMARC après coup donne un résultat moins fiable
  que celui du serveur qui a reçu l'email. DKIM peut se revérifier, mais les clés tournent et l'email peut avoir été modifié par une liste de diffusion.
- Le serveur de la boîte (Infomaniak, OVHcloud, Google, Microsoft, Stalwart) a **déjà** fait SPF, DKIM, DMARC et ARC à la réception,
  et l'écrit dans l'en-tête `Authentication-Results` (RFC 8601), précédé de son identifiant (`authserv-id`).
- Coût de mail-auth : avec la cryptographie en pur Rust (`rust-crypto`), il tire `rsa` 0.9.10, touché par **RUSTSEC-2023-0071** (attaque Marvin ;
  sans effet ici, car nous ne ferions que vérifier des signatures avec des clés publiques, mais `cargo deny` échoue et il faudrait une exception),
  plus une quinzaine de doublons RustCrypto (`digest` 0.10/0.11, `der`, `spki`, `pkcs1`, `pkcs8`, `signature`, `rand` 0.8/0.10, `getrandom` 0.2/0.4…)
  et deux transitives trop récentes (`curve25519-dalek` 5.1.0 du 29 nov., `ipnet` 2.12.3 du 29 nov.). Avec `aws-lc-rs` (son défaut), il tire la
  bibliothèque C AWS-LC (grosse compilation C, `cmake` possible) et une deuxième pile cryptographique à côté de `ring`. Il ajoute aussi un résolveur
  DNS complet (`hickory-resolver`) et un accès DNS sortant depuis le serveur. Il a changé de version mineure 4 fois en 5 semaines (0.14 → 0.17), un seul propriétaire.

Option retenue :
- **Lire `Authentication-Results` du seul serveur de confiance** : nouveau réglage de boîte `authserv_id` (ex. `mx.infomaniak.com`). Seul le premier en-tête
  portant cet identifiant compte ; tout autre `Authentication-Results` (qu'un expéditeur peut écrire lui-même) est ignoré. Petit analyseur pur dans `domain`,
  avec propriétés et cible de fuzzing (P1-T3). Sans en-tête de confiance : résultat « inconnu », traité comme non vérifié (aucun envoi automatique).
- `ac_p1_t3_dmarc_fail_own_domain_marked_suspicious` reste valable : on lit `dmarc=fail` dans l'en-tête de confiance.
- PLAN P1-T3 et EMAIL §2 étape 4 sont à modifier dans ce sens (décision d'architecture, donc cet ADR).
- Si un jour la boîte n'écrit pas d'`Authentication-Results`, on réévalue mail-auth à ce moment-là.

Autres options :
- B. mail-auth en `rust-crypto` : pur Rust, mais exception RUSTSEC-2023-0071 et une quinzaine d'exceptions de doublons à faire valider par Bello.
- C. mail-auth en `aws-lc-rs` : moins de doublons, pas d'avis RustSec, mais grosse bibliothèque C et deux piles cryptographiques.

## 4. Décision

1. `async-imap`, `mail-parser`, `lettre` et `ammonia` sont ajoutés aux versions ci-dessus, avec `tokio-rustls`, `rustls` (0.23.46 épinglée), `ring`
   et `rustls-native-certs`. Chacun n'entre dans un `Cargo.toml` qu'avec son premier usage : IMAP et TLS en P1-T1b, mail-parser en P1-T3, ammonia en
   P1-T8, lettre en P1-T9.
2. **Pas de `mail-auth`** : seul compte l'`Authentication-Results` du serveur de confiance de la boîte (`authserv_id`). PLAN P1-T3 et EMAIL §2
   étape 4 sont modifiés en ce sens.
3. Les cinq exceptions de doublons du §2 sont ajoutées à `deny.toml`, datées. Elles seront retirées quand les crates qui les tirent évolueront
   (Renovate).
4. `zeroize` 1.9.2 (effacement des mots de passe en mémoire, déjà dans `Cargo.lock` par webauthn-rs) n'est pas ajoutée : aucun usage en P1-T1b,
   et le `Secret` de P1-T1a n'a ni `Clone`, ni `Display`, ni `Serialize`. À reproposer si un besoin apparaît.

## 5. Limites de la vérification

- Vérification de P1-T1b (IMAP et TLS seulement) : 45 crates nouvelles dans `Cargo.lock`, toutes publiées au plus tard le 27 novembre 2026 ;
  `cargo deny` vert (avis, licences, sources, doublons avec les exceptions du §2).
- Je n'ai pas vérifié chaque version de chaque transitive contre la liste des propriétaires (seulement les crates directes et la pile TLS).

## 6. Ajout du 8 décembre 2026 : image (P1-T7b)

Bello a validé l'option « Oui : image, 4 formats » sur la carte du 8 décembre 2026 (14 h 51 UTC). Elle ne sert qu'à décoder puis réencoder une image reçue (JPEG, PNG, GIF, WebP) pour en montrer une copie reconstruite, jamais l'original. HEIC n'est pas pris en charge (bibliothèque C) : téléchargement seulement. Elle est confinée à la crate `render`, qui tournera dans un processus isolé sans réseau (T7b2).

| Crate | Version | Publiée le | Licence | Téléchargements | Propriétaires | Usage |
|---|---|---|---|---|---|---|
| `image` | 0.25.10 | 2026-03-10 | MIT OR Apache-2.0 | 285 M | theotherphil, fintelia, 197g, image-rs (publication automatique) | Décodage et réencodage des images, fonctionnalités `jpeg png gif webp` seulement (ni rayon, ni AVIF, ni TIFF) |

Transitives nouvelles (14, Rust pur) : bytemuck, byteorder-lite, color_quant, fdeflate, gif, image-webp, miniz_oxide (0.8), moxcms, png, pxfm, quick-error, weezl, zune-core, zune-jpeg ; flate2 et miniz_oxide 0.9 étaient déjà dans `Cargo.lock`. Un doublon, `miniz_oxide` 0.8 et 0.9 (png et flate2), devient une exception nommée de `deny.toml`. `cargo deny` n'a pas pu être lancé dans le conteneur du fil (outil absent) : la CI le vérifie.

## 7. Ajout du 16 décembre 2026 : normalisation Unicode (P5-T1a2)

Bello a validé l'option « Oui, l'ajouter » sur la carte du 16 décembre 2026 (16 h 08 UTC). BOT §4 demande de compter les longueurs après normalisation et de chercher les coordonnées sur une copie repliée ; la bibliothèque standard ne normalise pas. Utilisée seulement dans `domain` (sans I/O).

| Crate | Version | Publiée le | Licence | Téléchargements | Propriétaires | Usage |
|---|---|---|---|---|---|---|
| `unicode-normalization` | 0.1.26 | 2026-10-16 | (MIT OR Apache-2.0) AND Unicode-3.0 | 769 M | Manishearth, SimonSapin, huonw, kwantam, sujayakar (unicode-rs) | Formes NFC, NFD et NFKC des textes du bot |

Aucune crate nouvelle dans `Cargo.lock` : elle y était déjà, à la même version, par `stringprep` (sqlx).

## 8. Ajout du 16 décembre 2026 : client HTTP de l'adaptateur d'IA (P6-T1c)

Bello a validé l'option « hyper, déjà dans le projet » sur la carte du 16 décembre 2026, puis « Oui, want et try-lock » sur une seconde carte le même jour. L'adaptateur compatible OpenAI (ADR 0018) envoie une requête HTTP/1.1 au serveur du modèle ; la bibliothèque standard n'a pas de client HTTP. Ces trois crates étaient déjà dans `Cargo.lock` (par axum), aux mêmes versions ; elles deviennent des dépendances directes de `ai` seulement.

| Crate | Version | Publiée le | Licence | Téléchargements | Propriétaires | Usage |
|---|---|---|---|---|---|---|
| `hyper` | 1.13.0 | 2026-11-23 | MIT | 1 280 M | seanmonstar, hyperium:core | Client HTTP/1.1, fonctionnalités `client http1` seulement |
| `hyper-util` | 0.1.21 | 2026-09-24 | MIT | 758 M | seanmonstar | Adaptateur entre tokio et hyper (`TokioIo`) |
| `http-body-util` | 0.1.5 | 2026-08-12 | MIT | 741 M | seanmonstar | Lecture du corps de réponse avec plafond (`Limited`) |

Crates nouvelles dans `Cargo.lock`, tirées par `hyper/client` : `want` 0.3.2 et `try-lock` 0.2.5 (seanmonstar, MIT), notées dans `docs/DECISIONS.md`.

## 9. Ajout du 23 décembre 2026 : lecture du Markdown des articles (P4-T1d)

Bello a validé l'option « Oui, pulldown-cmark 0.13.6 » sur la carte du 23 décembre 2026 (13 h 53, heure de Paris), qui annonçait cette crate et `unicase`. Le texte d'un article du centre d'aide s'écrit en Markdown (SPEC F-KB-1) ; la bibliothèque standard ne le lit pas. Utilisée seulement dans `kb`, sans aucune fonctionnalité (ni `getopts`, ni `html`, ni `serde`, ni `simd`) : elle lit, notre code écrit le HTML, `ammonia` le nettoie.

| Crate | Version | Publiée le | Licence | Téléchargements | Propriétaires | Usage |
|---|---|---|---|---|---|---|
| `pulldown-cmark` | 0.13.6 | 2026-10-30 | MIT | 256 M | raphlinus, marcusklaas, Martin1887 | Lecture du Markdown (CommonMark) d'un article |

Crate nouvelle dans `Cargo.lock`, tirée par elle : `unicase` 2.10.0 (5 oct. 2026, seanmonstar, MIT OR Apache-2.0). `bitflags` et `memchr` y étaient déjà. Son `build.rs` ne fait rien sans la fonctionnalité `gen-tests`. Sans `simd`, elle interdit `unsafe` dans son propre code.

## 10. Ajout du 30 décembre 2026 : première page d'un PDF (P1-T7b3)

Bello a accepté l'ajout d'une bibliothèque pour l'aperçu des PDF le 30 décembre 2026 (6 h 11 UTC) ; le choix de `hayro` est technique (Claude) et lui est annoncé. Elle dessine la première page d'un PDF reçu en pixels ; la bibliothèque standard ne lit pas ce format (polices, images, compression). Confinée à la crate `render`, dans le processus isolé sans réseau, comme `image`.

| Crate | Version | Publiée le | Licence | Téléchargements | Propriétaires | Usage |
|---|---|---|---|---|---|---|
| `hayro` | 0.10.0 | 2026-12-07 | Apache-2.0 OR MIT | 10,3 M | LaurenzV | Dessin de la première page d'un PDF, fonctionnalité `embed-fonts` seulement (polices latines de remplacement) |

Rust pur, aucune bibliothèque C, aucun `build.rs` ajouté. `unsafe` est interdit dans `hayro` et `hayro-interpret`, mais présent dans des crates qu'elles tirent (`pic-scale`, `pxfm`, `fearless_simd`, `hashbrown`, un peu dans `hayro-syntax`) et qui voient les images d'un fichier hostile : c'est l'isolement de `render` qui protège. 36 crates nouvelles dans `Cargo.lock`, toutes publiées au plus tard le 25 décembre 2026, licences déjà admises. Cinq doublons deviennent des exceptions nommées de `deny.toml` : `hashbrown` 0.17, `phf`, `phf_generator` et `phf_shared` 0.13, `pxfm` 0.2.

Écartées : `pdfium-render` (bibliothèque C++ de Chromium, à livrer et à suivre à part), `mupdf` (AGPL), `pdf-render` (7 800 téléchargements).

## 11. Ajout du 30 décembre 2026 : chiffrement de la clé d'un service d'IA (P6-T11e)

Bello a validé l'option « Oui, utilise aws-lc-rs » sur la carte du 30 décembre 2026 (19 h 17 UTC). Elle chiffre en base la clé d'API saisie à l'écran (AES-256-GCM, sous-clé HKDF-SHA-256, ADR 0031 §2) ; la bibliothèque standard ne chiffre pas. Utilisée seulement dans `store`.

| Crate | Version | Publiée le | Licence | Téléchargements | Propriétaires | Usage |
|---|---|---|---|---|---|---|
| `aws-lc-rs` | 1.20.0 | 2026-12-12 | ISC AND (Apache-2.0 OR ISC) | 414 M | justsmth, skmcgrail, crypto-alg, équipe aws-lc-rs (AWS) | Chiffrement de la clé d'API, fonctionnalités `aws-lc-sys alloc` seulement |

Aucune crate nouvelle dans `Cargo.lock` : elle y était déjà, à la même version, par `rustls` (ADR 0017).
