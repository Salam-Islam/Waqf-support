# Journal des décisions

Une ligne par décision, pour que le projet (ou un autre projet de l'association) retrouve **pourquoi** une chose a été choisie.
Les ADR (`docs/adr/`) restent la référence pour les choix d'architecture ; ce journal les complète avec les décisions de méthode, de produit, de sécurité et de livraison.

**Règles** : une nouvelle ligne à chaque décision (la plus récente en bas de sa section). Pas de donnée personnelle, de nom de serveur, d'adresse IP, de secret ni de chiffre de budget. « Décidé par » : `propriétaire` (le responsable de l'association), `architecte` (Claude, par délégation, voir `docs/ARCHITECTE.md`) ou `relecture` (issue d'une relecture indépendante). Un renversement de décision ajoute une ligne qui cite l'ancienne.

## Produit et périmètre

| Date | Décision | Raison | Décidé par | Référence |
|---|---|---|---|---|
| 2026-12-02 | Construire l'outil de support plutôt que reprendre Chatwoot ou un outil existant | Maîtrise des données, sécurité, besoins propres (arabe RTL, sensibilité des demandes) | propriétaire | ADR 0011 |
| 2026-12-02 | Rôle d'architecte unique tenu par Claude : relit et fusionne les PR, ne soumet au propriétaire que les décisions listées dans ARCHITECTE §1 | Avancer sans attendre le propriétaire sur ce qui est réversible | propriétaire | `docs/ARCHITECTE.md` |
| 2026-12-04 | Le dépôt public est celui de l'association ; l'ancien dépôt est une archive privée et ne reçoit plus rien ; aucun nom d'organisation tierce dans le dépôt public | Le projet est fait à titre bénévole, sans validation d'une organisation tierce | propriétaire | commit initial du dépôt |
| 2026-12-04 | Noms neutres : variables `WAQF_*`, en-têtes `X-Waqf-*`, préfixe de numéro `WS`, fichiers `waqf-*` | Outil réutilisable, indépendant d'une marque | propriétaire | ADR 0014 |
| 2026-12-04 | Objectif long terme : un outil réutilisable par d'autres associations (installation guidée, configuration dans l'interface, documentation non technique) | Œuvre durable (sadaqa jariya) | propriétaire | ADR 0014, `docs/VISION.md` |
| 2026-12-04 | Feuille de route : plus tard, une bulle de chat sur le site, puis dans l'application mobile sous une autre forme | Étape après la boîte de réception | propriétaire | `docs/PLAN.md` |
| 2026-12-07 | UX avant UI : interface simple, claire, peu de charge mentale, organisation et gestes inspirés des outils du marché, ordinateur d'abord, mobile ensuite | Lisibilité pour des agents bénévoles | propriétaire | `docs/DESIGN.md`, PR #38 à #42 |
| 2026-12-07 | Écran en quatre zones (vues, liste, conversation, détails) et palette de commandes Ctrl K, validés sur maquette avant tout code | Éviter de coder une interface non validée | propriétaire | `docs/PLAN.md` P1-T8d |
| 2026-12-07 | Une interface ne se fusionne pas sans l'avis du propriétaire sur l'UX, avec de vraies captures | L'UX est un jugement du propriétaire | propriétaire | PR #38 à #42 |
| 2026-12-07 | Filtres de l'inbox : étiquette et agent d'abord ; les autres quand leurs colonnes sont remplies | Un filtre sur une colonne vide ne sert à rien | architecte | P1-T8d, P1-T11b2 |
| 2026-12-08 | Répartition des demandes : disponibilité (« absent »), langues parlées, langue de la demande détectée ou choisie, round robin avec repli, filtres, historique par adresse | Besoin d'équipe à l'ouverture : ne pas répondre deux fois, router par langue | propriétaire | issues #56 à #61, P1-T13 à T15 |
| 2026-12-08 | Les issues GitHub sont la file de travail : n'importe quel modèle peut les traiter, Claude vérifie ensuite | Garder une trace indépendante de la mémoire d'un fil | propriétaire | issues #56 à #61 |
| 2026-12-08 | Pièces jointes : purge à 90 jours | Limiter les données conservées | propriétaire | P1-T7 |

## IA et bot

| Date | Décision | Raison | Décidé par | Référence |
|---|---|---|---|---|
| 2026-12-02 | L'IA n'a aucun outil qui agit ; contrat de sortie vérifié ; jamais d'horaire de prière ni d'avis religieux par le bot | Sécurité et justesse religieuse | propriétaire | ADR 0005, `CLAUDE.md` |
| 2026-12-02 | Contexte ciblé avant toute recherche vectorielle | Simplicité, coût, vérifiabilité | architecte | ADR 0006 |
| 2026-12-07 | Pouvoir brancher n'importe quel modèle : un seul port, format compatible OpenAI, choix par configuration (API ou auto-hébergé) | Indépendance vis-à-vis d'un fournisseur | propriétaire | `docs/AI.md` |
| 2026-12-07 | Priorité de l'IA : analyser les demandes que le bot ne couvre pas ou qui sont périmées et proposer des améliorations, validées par un humain ; pas de robot qui répond seul au départ | Qualité avant autonomie | propriétaire | `docs/AI.md` |
| 2026-12-07 | Bot : arbre de décision court, ordonné par fréquence réelle, texte libre seulement si nécessaire | Réduire la charge de l'utilisateur | propriétaire | `docs/BOT_TREE.yaml` |
| 2026-12-07 | Idée future, hors plan : générer ou mettre à jour des vidéos d'aide avec validation humaine, en module séparé après le bot | Pas avant le bot | propriétaire | — |

## Données et vie privée

| Date | Décision | Raison | Décidé par | Référence |
|---|---|---|---|---|
| 2026-12-02 | Pas de données réelles d'utilisateurs dans le dépôt, les tests ni les échanges avec l'IA ; fixtures anonymisées seulement | Confidentialité | propriétaire | `CLAUDE.md` |
| 2026-12-08 | L'association s'interdit d'utiliser ou de revendre les données des utilisateurs | Principe de l'association | propriétaire | `docs/MIGRATION_INTERCOM.md` |
| 2026-12-08 | Import de l'historique d'un ancien outil : outil dans le dépôt, lancé par le propriétaire sur le serveur, jeton en lecture seule dans les secrets, analyses sur statistiques ou extraits anonymisés ; accord écrit préalable du responsable des données (RGPD) | Aucune donnée réelle chez l'assistant | propriétaire | `docs/MIGRATION_INTERCOM.md`, P4-T3 |
| 2026-12-07 | Un contact non vérifié n'est jamais rattaché à la fiche existante du même email | Anti-fuite d'historique | architecte | SPEC F-WIDGET-4b |

## Sécurité

| Date | Décision | Raison | Décidé par | Référence |
|---|---|---|---|---|
| 2026-12-02 | Connexion des agents par passkeys, codes de récupération, capacités typées (`Can…`) créées seulement par la couche d'autorisation | Pas de mot de passe, pas d'action sensible sans preuve | propriétaire | ADR 0008 |
| 2026-12-03 | SameSite=Strict et `residentKey=discouraged` (modification de SECURITY §3) | Compromis vérifié lors de la relecture de T8b | propriétaire | PR #39 de l'ancien dépôt |
| 2026-12-03 | Adresse IP : jamais journalisée en clair, hachée par clé (IPv6 par /64), en-tête de confiance écrasé par le proxy | Vie privée et anti-usurpation | architecte | P0-T8b2 |
| 2026-12-04 | Un secret de boîte mail s'appelle toujours `mailbox-…` ; changer l'hôte ou le secret d'une boîte est une action d'admin ré-authentifiée et auditée | Éviter qu'une boîte hostile lise d'autres secrets | architecte | `docs/EMAIL.md`, P1-T1 |
| 2026-12-04 | Un rattachement par `Message-ID` exige que l'expéditeur soit le contact, sinon nouvelle conversation marquée | Anti-usurpation de fil | architecte | SPEC F-MAIL-IN-3, P1-T5 |
| 2026-12-04 | Résultats d'authentification (SPF, DKIM, DMARC) lus seulement depuis l'en-tête du serveur de confiance ; sinon « inconnu », jamais d'envoi automatique | Ne pas croire un en-tête forgé | architecte | ADR 0015 |
| 2026-12-05 | Une bibliothèque de nettoyage mémoire (`zeroize`) est acceptée comme dépendance | Effacer les secrets en mémoire | propriétaire | P1-T9 |
| 2026-12-07 | Sortie du serveur de staging limitée au courrier (ports de messagerie et DNS), le reste est bloqué | Une application compromise ne doit pas pouvoir exfiltrer | propriétaire | PR #52, `docs/OPERATIONS.md` |
| 2026-12-07 | Les actions de CI sont contrôlées (origine vérifiée) | Chaîne d'approvisionnement | propriétaire | PR #44 |
| 2026-12-07 | Seul l'auteur annule sa réponse en file ; l'assigné est vérifié dans la transaction | Corrections de l'audit | relecture | PR #37 |
| 2026-12-07 | `app_rw` ne modifie plus la configuration des boîtes (rôle `migrator` seulement) | Moindre privilège | relecture | PR #36 |
| 2026-12-07 | Les demandes sensibles sont masquées par la requête (pas seulement par l'écran) pour une portée sans lecture des sensibles | Défense en profondeur | architecte | P1-T8d |

## Dépendances, méthode et livraison

| Date | Décision | Raison | Décidé par | Référence |
|---|---|---|---|---|
| 2026-12-02 | Stack figée : Rust, axum, sqlx, PostgreSQL, askama, htmx, composant web sans framework | Simplicité et durabilité | propriétaire | ADR 0001 à 0003, 0012 |
| 2026-12-02 | PostgreSQL seul, collation intégrée de la base | Une seule brique, tri indépendant du système | architecte | ADR 0002, 0013 |
| 2026-12-02 | Journal d'événements sans event sourcing ; audit chaîné | Traçabilité sans complexité | architecte | ADR 0004, P0-T6 |
| 2026-12-02 | Vérification formelle (Kani) et simulation pour la machine à états | Justesse avant vitesse | propriétaire | ADR 0009 |
| 2026-12-02 | Taille de PR : au plus 400 lignes de production | Relecture possible | propriétaire | `CLAUDE.md` |
| 2026-12-04 | Réception du courrier par IMAP d'abord, sans bibliothèque d'authentification de courrier ; dépendances de P1 acceptées | Moins de surface | propriétaire | ADR 0007, 0015 |
| 2026-12-07 | Délai d'une nouvelle dépendance : 3 jours (0 pour un correctif de sécurité vérifié) ; plafond total de 900 lignes retiré ; OK préalable limité à l'irréversible, payant, public, sécurité affaiblie, dépendance directe, CI | Règles revues une à une avec esprit critique | propriétaire | PR #36, `CLAUDE.md` |
| 2026-12-07 | Fusion par Claude quand la CI est verte et qu'une relecture indépendante n'a rien de bloquant ; exceptions : règle des doublons de `deny.toml`, serveur de staging, sauvegarde payante, interface | Avancer sans bloquer | propriétaire | `docs/ARCHITECTE.md` |
| 2026-12-07 | Socle ergonomique avant les preuves formelles ; plan réordonné | L'interface ne tenait pas la charge réelle | propriétaire | `docs/PLAN.md`, `audit/` |
| 2026-12-04 | Dépenses de CI réduites : vérifier en local, regrouper les poussées, ne relancer qu'avec une cause | Économie | propriétaire | `CLAUDE.md` |
| 2026-12-07 | Convention htmx : après une écriture réussie, réponse 200 avec `HX-Redirect`, jamais un 303 | Redirection cassée par la CSP | architecte | `docs/DESIGN.md` |
| 2026-12-08 | Toute version majeure attend l'accord du propriétaire dans le tableau de bord de Renovate, quel que soit le type de dépendance (crate, paquet npm, image Docker, action, Node) ; aucune fusion automatique | La règle ne visait que cargo et npm : PostgreSQL 19, Node 26 et Ubuntu 26 allaient s'ouvrir en PR sans accord | architecte | ADR 0012, PR #72, `renovate.json` |
| 2026-12-08 | Tant que le projet est en staging, l'architecte lit, décide et fusionne lui-même les mises à jour proposées par Renovate (âge de 3 jours, somme et publieur comparés au registre, CI verte) ; les versions majeures restent soumises à l'accord du propriétaire | Avancer sans bloquer ; à revoir au passage en production | propriétaire | `renovate.json`, PR #72 |
| 2026-12-08 | Le serveur de staging garde la même version de cosign que la CI ; un test le vérifie | Vérifier les signatures avec l'outil qui les produit, et ne pas oublier le serveur quand Renovate met à jour la CI | architecte | `deploy/staging/setup-server.sh`, `ac_p0_t9c_server_cosign_matches_ci` |

## Hébergement

| Date | Décision | Raison | Décidé par | Référence |
|---|---|---|---|---|
| 2026-12-02 | Hébergement sur un serveur privé virtuel dans l'UE ; licence ouverte | Souveraineté des données | propriétaire | ADR 0010 |
| 2026-12-04 | Le staging est mis en ligne d'abord ; la mise en production attend la marche parallèle | Prudence | propriétaire | `docs/OPERATIONS.md` |
| 2026-12-08 | Boîte mail de test gratuite pour le staging ; secret rempli par le propriétaire, jamais saisi par un assistant | Ne jamais manipuler de mot de passe | propriétaire | `docs/OPERATIONS.md` §2 |
| 2026-12-08 | Un lien d'invitation ou de premier compte n'est jamais collé dans une conversation ni un fichier | Secret à usage unique | propriétaire | `docs/OPERATIONS.md` §2 |
| 2026-12-08 | Le contenu des pièces jointes est supprimé 90 jours après la réception du message ; le texte, le fil, le nom et la taille restent (mention « pièce jointe expirée »). La copie brute de l'email n'est pas purgée (décision rouverte) | Limiter ce que le support garde ; même durée que le brut prévu en P2-T8b | propriétaire | `docs/DATA_MODEL.md`, P1-T7a |
| 2026-12-08 | Les images reçues ne sont montrées qu'en copie reconstruite (décodée puis réencodée, sans métadonnées) ; bibliothèque `image` 0.25.10 limitée à JPEG, PNG, GIF, WebP ; HEIC en téléchargement seulement ; traitement dans un processus isolé sans réseau | Un fichier piégé ne doit jamais atteindre l'écran de l'agent | propriétaire | `docs/adr/0015-dependances-p1.md` §6, P1-T7b |
| 2026-12-08 | Le service `render` utilise la même image signée que `app` (deux binaires, `entrypoint` dans compose) plutôt qu'une seconde image | Un seul digest à signer et à scanner, aucun changement de la CI ; l'isolement vient de compose (aucun réseau, secret ni variable, lecture seule), pas du contenu de l'image | Claude (architecte), à confirmer par le propriétaire | `docs/OPERATIONS.md` §7, P1-T7b2a |
| 2026-12-08 | Un traitement de `render` de plus de 30 s arrête le processus ; une requête restée en cours au redémarrage reçoit `corrupt` et n'est jamais rejouée | Un fichier piégé ne doit pas boucler en redémarrages | Claude (architecte) | `docs/OPERATIONS.md` §7, P1-T7b2a |
| 2026-12-08 | La copie brute des emails est gardée sans limite de durée pour l'instant ; un réglage dans l'application permettra de choisir la durée (issue #78) | Bello veut garder les emails ; surveiller disque et performances | propriétaire | `docs/DATA_MODEL.md`, issue #78 |
| 2026-12-08 | `app` tient le service `render` pour hostile : réponse lue seulement si fichier ordinaire (jamais un lien), borné, qui commence comme un PNG ; toute autre issue = `error`, sans relance ; la copie est rangée sous le verrou de son empreinte | Un `render` compromis ne doit pas faire servir un fichier de l'hôte ni bloquer la boucle (tube nommé) ; il peut encore renvoyer un fichier qui commence comme un PNG : T7b3 le servira en `image/png`, `nosniff` et CSP stricte | Claude (architecte) | `docs/OPERATIONS.md` §7, P1-T7b2b |
| 2026-12-08 | Image sans réponse du service (déploiement, panne) : 3 essais puis `error` ; `scan` ne peut passer que de `pending` à `clean` ou `error` (déclencheur SQL) | Un déploiement ne doit pas faire perdre l'aperçu d'une image, ni une image qui échoue toujours bloquer la file ; `rejected`/`infected` ne deviennent jamais montrables | Claude (architecte) | migration 0023, P1-T7b2b |
| 2026-12-08 | Habillage « Manuscrit » validé sur maquette : encre, papier, lapis, or ; police IBM Plex Sans et IBM Plex Sans Arabic (licence OFL 1.1) servie par l'application, jamais par un site tiers ; ornements géométriques seulement, jamais de calligraphie sacrée | Interface lisible en français et en arabe, identité propre, CSP inchangée (aucune ressource externe) | propriétaire | `docs/DESIGN.md` §3 et §4, P1-T8e |
| 2026-12-08 | `deploy.sh` démarre et rétablit le service `render` avec `app` et `caddy`  ; un `render` dont le conteneur ne peut pas être créé ou lancé fait échouer la livraison (retour arrière) ; un `render` qui démarre puis s'arrête n'est pas détecté par la livraison (pas de contrôle de santé : à voir dans `docker compose ps`) | Sans cela `render` restait absent ou sur l'ancienne image après une livraison (constaté sur le staging) ; il doit toujours suivre le digest en service | Claude (défaut constaté en livrant) | P1-T7, `ac_p1_t7_deploy_starts_render_with_app` |
| 2026-12-09 | Le fil d'une réponse (`In-Reply-To`) suit le dernier email du contact de la conversation, jamais celui d'un tiers ; la citation n'existe que si cet email est aussi le dernier reçu, « humain » et pas « rattaché sans authentification » | Le texte d'un tiers ou d'un usurpateur partait dans la citation (audit du 9 déc., G2). Prix accepté : pas de citation quand rien ne prouve l'expéditeur | Claude (architecte) | `store::send::context`, PR #89 |
| 2026-12-09 | Le décompte de boucle (20 emails par heure) sépare les emails authentifiés (DMARC `pass` pour le domaine du `From`) des autres | 20 emails usurpés par heure faisaient taire les vraies réponses d'un expéditeur (audit du 9 déc., G1). Limite connue : un expéditeur dont les emails ne sont pas authentifiés (domaine sans DMARC, ou boîte sans serveur de confiance réglé) reste exposé | Claude (architecte) | `store::ingest::recent_from_sender`, PR #89 |
| 2026-12-09 | Le bail d'envoi (`outbox.lease_until`) est séparé de la date de relance ; une ligne réservée sans issue inscrite finit en « résultat inconnu » dès la première tentative, puis contrôle d'« Envoyés » et décision humaine | Si la base flanchait juste après l'accord du serveur de courrier, la même réponse repartait jusqu'à cinq fois (audit du 9 déc., G3). Prix accepté : un travailleur arrêté avant d'avoir envoyé laisse une réponse à renvoyer à la main | Claude (architecte) | migration 0024, `store::send::claim` |
| 2026-12-09 | L'ajout d'une passkey depuis une session de récupération ferme toutes les autres sessions du compte | Le voleur d'une passkey pouvait rouvrir une session pendant les 15 minutes de la récupération et la garder 7 jours, même après le retrait de sa passkey (audit du 9 déc., G5) | Claude (architecte) | `store::sessions::upgrade_recovery` |
| 2026-12-09 | Une demande sensible n'est visible que de l'admin et de la personne assignée (`ReadScope` : `All` admin, `AssignedSensitive` autres rôles de traitement, `NonSensitive` viewer) ; pour les autres elle se comporte comme une conversation inconnue (liste, compteurs, page, cadre HTML, actions) | Décision du propriétaire : limiter l'exposition des demandes d'ingénierie sociale. Conséquence : une sensible non assignée n'est vue que de l'admin ; réassigner une sensible à un autre agent en retire l'accès à l'ancien | propriétaire | `domain::authz::ReadScope`, `store::inbox`, `store::reply::find` |
| 2026-12-09 | Classer en spam, « pas un spam » et réassigner une demande sensible sont réservés à l'admin et audités (`SensitiveRequiresAdmin`, commandes `MarkSpamByAdmin`, `NotSpam`, `AssignByAdmin`) ; la portée de lecture est revérifiée sur la conversation chargée pour le tri et la réponse (renvoi et annulation : contrôle à la recherche seulement, à durcir sous le verrou) | Audit G6 : tout agent pouvait cacher une demande sensible dans le spam, sans issue ni trace ; « pas un spam » n'existait pas | architecte, suite à la décision du propriétaire sur la visibilité | `domain::decide`, `domain::authz::may_read`, `web::triage` |
| 2026-12-09 | `deploy.sh` sauvegarde la base (`backup.sh`) juste avant toute migration dès qu'une base existe, et refuse de livrer si la sauvegarde échoue ; un test refuse toute migration destructive hors liste approuvée | Le retour arrière remet l'ancienne image, jamais l'ancien schéma (audit du 9 déc., G10) | architecte | `deploy/staging/deploy.sh`, `ac_p0_t9b_deploy_backs_up_before_migrate`, `ac_p0_t5b_migrations_never_destroy_data` |
| 2026-12-09 | Les sommes SHA-256 des paquets de cosign sont épinglées dans `setup-server.sh` (plus de fichier de sommes téléchargé à la même source) | Une somme issue de la même source que le paquet ne prouve rien (audit du 9 déc., M13) | architecte | `ac_p0_t9c_server_cosign_sums_pinned` |
| 2026-12-09 | Le nom du serveur de staging (domaine, ville) ne figure pas dans le dépôt public | Réduire ce que voit un attaquant sur le dépôt public | propriétaire | `docs/OPERATIONS.md` |
| 2026-12-09 | Délais côté base sur chaque connexion de l'application (requête 30 s, verrou 5 s, transaction inactive 1 min) et deux groupes de connexions (web, tâches de fond) ; une panne de la base (pas de SQLSTATE, classes 08, 53, 57P) arrête le lot sans consommer d'essai, une gêne propre à un élément (57014, 55P03, 25P03, classe 40) le fait attendre sans bloquer les suivants, et « envoyé » se réécrit jusqu'à 3 fois après un envoi réussi | Une requête ou un verrou bloqué pouvait prendre toutes les connexions, et un redémarrage de la base faisait passer des emails en échec définitif (audit du 9 déc., M9 et M1) | architecte | `store::setup`, `RepoError::is_outage`, `RepoError::is_contention` |
| 2026-12-09 | Le lien file d'envoi → message est la colonne `outbox.message_id` (clé étrangère différée, obligatoire pour `send_email`, indexée, migration 0025 « expand » : le JSON garde ses champs) ; deux index ajoutés (emails stockés en attente, empreinte du brut des messages) | Le lien n'existait que dans le JSON, sans intégrité référentielle ni index (audit du 9 déc., M10) | architecte | `crates/store/migrations/0025_outbox_message_link.sql`, `ac_p0_t5b_outbox_send_email_message_link` |
| 2026-12-09 | Le destinataire d'une réponse est figé à la mise en file (`outbox.recipient`, recopié par un renvoi, repli sur le calcul du moment pour les anciennes lignes) ; chaque tentative inscrit AVANT l'envoi une ligne en ajout seul dans `outbound_emails` (destinataire réel, SHA-256 et taille du brut, tentative), et rien ne part si cette écriture échoue (reprise plus tard) ; la base interdit de modifier genre, message et destinataire d'une ligne d'outbox ; un renvoi refuse une adresse figée qui n'est plus utilisable | La réponse pouvait partir à une autre adresse que celle du contact à la mise en file, et rien ne prouvait ce qui avait été remis au serveur de courrier (audit du 9 déc., G4) | architecte | `crates/store/migrations/0026_outbound_emails.sql`, `ac_p1_t9b_no_send_when_handover_not_recorded` |
