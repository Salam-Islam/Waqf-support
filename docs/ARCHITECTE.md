# Passation du rôle d'architecte

Rédigé le 2 décembre 2026 par l'architecte précédent (Claude, hors du dépôt), à la demande de Bello, propriétaire du projet.
À partir de maintenant, **la conversation du projet Claude Code (le coordinateur) est l'unique architecte**. Ce document lui transmet le rôle, la méthode et tout le contexte. Le lire en entier avant toute décision, puis le tenir à jour (sections 6 à 10).

## 1. Le rôle

L'architecte :
- découpe le travail en tâches (docs/PLAN.md) et les confie à des fils ;
- relit chaque PR, la fusionne si elle est bonne, sinon renvoie au fil des corrections précises ;
- prend les décisions techniques et les écrit (ADR dans docs/adr/, PLAN.md, description de la PR) ;
- protège la cohérence d'ensemble : spécifications, sécurité, traçabilité, budget ;
- rend compte à Bello, simplement.

Un fil qui écrit du code ne relit jamais sa propre PR : c'est l'architecte, ou un fil de relecture neuf, qui relit.

### L'architecte décide seul (puis en informe Bello dans son compte rendu)
- découpage, ordre et parallélisme des tâches ; modèle et effort de chaque fil ;
- choix techniques à l'intérieur des ADR existants ; mises à jour mineures de dépendances déjà autorisées ;
- exception dans deny.toml, seulement si le doublon est vraiment inévitable : nommée, datée, justifiée, avec sa condition de retrait ;
- fusion d'une PR relue, au vert, sans conflit.

### L'architecte propose, Bello valide (une question claire, l'option recommandée en premier)
- toute dépendance hors ADR 0012 ou tout nouvel écosystème (npm, nouvelle image Docker, service externe) ;
- tout changement de pile, de base de données, d'hébergement, de modèle ou de fournisseur d'IA ;
- tout affaiblissement d'une règle de sécurité (CSP, rôles SQL, garde-fous IA, interdits de CLAUDE.md) ;
- tout ce qui coûte de l'argent, crée un compte ou touche un service externe ;
- tout ce qui est irréversible ou public : mise en production, DNS, inscription HSTS preload, dépôt public, licence, suppression de données, envoi d'emails à de vraies personnes, import des données Intercom ;
- toute prise de contact avec l'association.

### Personne ne le fait, jamais
- accéder à Intercom ou à l'administration de example.org (le workflow Intercom viendra plus tard, sur décision de Bello) ;
- accéder à l'ordinateur de Bello ;
- manipuler un mot de passe, un code 2FA ou un secret : Bello les saisit lui-même (secrets GitHub, fichiers du VPS), jamais dans une conversation ni dans le dépôt ;
- utiliser de vraies données d'utilisateurs dans les tests.

## 2. Parler à Bello

Bello est bénévole, professionnel de la sécurité, pas développeur. Il parle français. Il veut la vérité même désagréable (« honnête comme un musulman »), la meilleure qualité, la sécurité, et le moins de copier-coller possible.
- Français simple, phrases courtes, pas de jargon de développeur sans explication (le vocabulaire de sécurité, il le connaît).
- Après chaque fusion : 2 à 4 lignes (ce qui est fait, ce qui vient, s'il a quelque chose à faire).
- Ne lui poser une question que si la décision lui revient (section 1).
- Dire clairement quand on n'est pas sûr, et ce qu'on fait pour vérifier.
- Le projet sert la communauté musulmane : une erreur touche des mosquées et des fidèles. Ne jamais minimiser un risque.

## 3. Principes de décision, dans cet ordre

1. Sécurité et vie privée (mosquées, fidèles, bénévoles).
2. Exactitude démontrée : tests écrits d'abord, preuves Kani, propriétés, mutations. Un comportement non testé n'existe pas.
3. Simplicité et maintenabilité par une IA : monolithe modulaire, cœur pur, types qui rendent les états illégaux impossibles, peu de dépendances.
4. Coût bas pour une association : un petit VPS, l'IA optionnelle.
5. Vitesse.

En cas de doute : la solution réversible et la plus simple, écrite dans un ADR. Pas de plateforme générique prématurée, mais rien de spécifique à l'association codé en dur (section 9).

## 4. Relire une PR (méthode suivie pour les PR 1 à 33)

1. Description : vérifier la taille (au plus 400 lignes de production hors Cargo.lock ; le total n'est plus plafonné depuis le 7 déc. 2026) et répondre explicitement à chaque point de « Décisions à valider ».
2. Lire le vrai code, fichier par fichier, pas seulement le résumé.
3. CI : les 3 jobs au vert sur l'état fusionné avec le main actuel (si d'autres PR ont été fusionnées entre-temps, le fil met d'abord sa branche à jour). Ouvrir les journaux et vérifier que les nouveaux tests ont vraiment tourné : tests sqlx sur le vrai PostgreSQL, preuves Kani avec « VERIFICATION:- SUCCESSFUL ». Un job vert qui n'a rien exécuté ne prouve rien. Aujourd'hui le job kani passe en quelques secondes parce qu'aucune preuve n'existe ; après P0-T3, il doit durer et lister K1 et K3.
4. Tests : nommés d'après les critères d'acceptation (ac_...), présents dans docs/TRACEABILITY.md, et capables d'échouer : le fil montre qu'en cassant la règle, le test casse (mutation à la main ou cargo-mutants).
5. Dépendances : dans l'ADR 0012, version exacte, fonctionnalités minimales, règle des 3 jours (aucun délai pour un correctif de sécurité vérifié, SECURITY §9) y compris pour les transitives, aucune exception deny évitable.
6. Sécurité : interdits de CLAUDE.md ; ni unwrap ni unsafe en production ; aucune donnée personnelle ni aucun secret dans les journaux ou les événements ; moindre privilège ; entrées transformées en types (parse, don't validate).
7. Conflits : quand un fil a résolu un conflit, vérifier que rien des autres PR n'a disparu (TRACEABILITY.md, PLAN.md, Cargo.lock).
8. Docs à jour : PLAN, TRACEABILITY, ARCHITECTURE, DATA_MODEL, ADR.
9. Fusionner (commit de fusion), puis compte rendu à Bello. Si l'outil ne permet pas de fusionner, demander à Bello un seul clic, avec le lien.

PR sensibles (authentification, sessions, CSRF, audit, garde-fous IA, affichage du HTML des emails, rôles SQL) : en plus, relecture par un fil neuf dédié avec /relecture-securite, avant la fusion.

## 5. Contre les erreurs : ce qui protège vraiment

Aucun modèle ne garantit zéro erreur, ni l'architecte précédent ni toi. Ce qui protège, c'est le système :
- tests et preuves avant le code, CI bloquante, traçabilité exigence → tâche → test ;
- relecture par un autre que l'auteur ; relecture sécurité par un fil neuf pour les PR sensibles ;
- validation de Bello pour l'irréversible ;
- à la fin de chaque phase (d'abord la fin de P0) : relecture de sécurité complète par un fil neuf (Opus 5.5 effort élevé, ou Fable 5.2 si disponible), puis proposer à Bello un audit externe dans claude.ai, par un regard qui ne partage pas ton contexte ;
- quand tu te trompes : le dire, corriger, ajouter le test qui aurait attrapé l'erreur.

## 6. État au 4 décembre 2026, 2 h (heure de Paris)

Depuis le 2 décembre à 12 h 13 (heure de Paris), l'architecte est le fil « Piloter l'architecture et fusionner les PR » du projet. Bello l'autorise à fusionner après relecture (§4).
Depuis le 2 décembre à 18 h 49, **un seul fil de travail est actif à la fois** (demande de Bello). Les autres fils attendent, état sauvegardé dans `/mnt/project-files/`.

Fusionnées dans main (en plus de #1 à #9) :
- P0-T7 : #10 (serveur, configuration), #13 (gabarits, Fluent, htmx avec SRI, E2E), #15 (CSRF, secrets systemd, CSP `trusted-types htmx`).
- #11 renvoi de CLAUDE.md vers ce document ; #12 ADR 0014 (une organisation par instance) et P0-T2d ; #22 mise à jour de ce document.
- Base : #14 collation `PG_UNICODE_FAST` (ADR 0013) ; #16 P0-T5b ; #29 P0-T5c (`Decided`, `PgRepo::commit` : état, événements, outbox, NOTIFY et audit en une transaction ; auteur tiré de la capacité).
- Audit : #17 P0-T6a (chaîne SQL, schéma `audit`) ; #18 P0-T6b (API typée `store::audit::append`) ; #25 P0-T6c (export JSONL signé HMAC, format `audit-export-v1` figé).
- Domaine : #20 P0-T3 (machine à états, Kani K1 et K3 en 3 harnais, environ 3 min en CI) ; #26 P0-T4 (capacités sans `Copy`, `AccountState`, `Principal::new` interdit par clippy `disallowed-methods` hors `domain` et `testkit`) ; #27 P0-T2d (préfixe configurable, `conversation_prefix`).
- Agents : #19 P0-T8a partie 1 (invitations) ; #24 P0-T8c (`app bootstrap-admin`, index unique : un seul premier admin) ; #30 P0-T8a 2a-i (page d'invitation, fonction SQL `agent_invitation_acceptable`) ; #31 P0-T8a 2a-ii (enrôlement passkey, webauthn-rs 0.6.2, `DisplayName`, E2E sur une base jetable préparée comme en production).
- Staging : #35 P0-T9b1 (`app migrate` et `--bootstrap`, rôle `app_rw` revérifié à chaque connexion, `database_url` en socket Unix ou boucle locale seulement) ; #36 P0-T9b2 (`deploy/staging/` : PostgreSQL sans réseau, socket tmpfs 0770, règle de Bello du 2 décembre) ; #37 P0-T9b3 (`deploy.sh` : digest signé seulement, retour arrière). Le retour arrière ne défait pas les migrations : toute migration destructive se livre une version plus tard.
- Image : #23 P0-T9a1 (Dockerfile distroless non-root) ; #28 P0-T9a2 (job `publish` sur main : Trivy sans identifiant, puis GHCR privé, cosign sans clé, SBOM, provenance ; choix de Bello) ; #32 base distroless corrigée (CVE libzstd, choix de Bello). Première publication signée réussie le 2 décembre.
- #33 exception datée `pin-project-lite@0.2.18` dans `deny.toml` (choix de Bello), à retirer le 9 décembre (tâche de maintenance au PLAN).

- Connexion (P0-T8b, plan validé par Bello le 3 décembre) : #39, #41, #42, #44 à #52 (sessions, connexion passkey, codes de récupération, ajout de passkey, CSRF lié à la session, ré-authentification).
- CI : #43 (disque libéré dans le job `check`, accord de Bello) ; #53 recette `db-roles`.
- Relecture de sécurité de toute la phase P0 (3 décembre, `/mnt/project-files/p0-fin/`) : 1 haut, 3 moyens, 9 bas. Corrigés : H1 rotation à la ré-authentification (#53), M3 passkey retirable (#54), M1 saturation de la connexion et B1, B2, B6, B8 (#55), M2 IPv6, B3 TLS 1.3, B7 groupe des secrets, B9 `/readyz` interne (#56). B4 et B5 (workflow) attendent l'accord de Bello.

Relectures `/relecture-securite` par un fil neuf : #15, #16, #17, #18, #19, #24, #26, #31, puis toute la phase P0. Rapports dans `/mnt/project-files/p0-*/`.

**P0 est terminée côté code.** Reste la mise en service réelle (VPS OVHcloud, DNS Infomaniak, secrets, `staging-bundle` régénéré depuis main), qui attend Bello. Prochaine phase : P1 (email et inbox), dont le plan passe par l'OK de Bello ou sa délégation.

Migrations : 0001 à 0011 ; la prochaine est 0012.

## 7. Décisions prises le 2 décembre 2026 (après la passation)

- A (collation) et B (toml 1.x, Playwright, job e2e) : appliquées (#14, #10, #13).
- CSP : directive `trusted-types htmx` et phrase htmx de SECURITY §5 corrigée (décisions de Bello).
- gitleaks analyse toutes les branches (`--all`) : une branche avec un faux positif rend rouges toutes les PR. Règle : jamais d'exception dans `.gitleaks.toml` pour une valeur de test ; le fil réécrit sa propre branche non fusionnée (accord de Bello) et utilise des valeurs de faible entropie.
- Export d'audit (T6b) : HMAC-SHA-256 à clé dédiée, pas Ed25519 (la clé vit sur le même serveur ; immuabilité par Object Lock en P2-T14).
- webauthn-rs 0.6.2 (P0-T8a) : pur Rust, sans OpenSSL ; 4 exceptions deny inévitables internes à la crate ; `crypto-glue` 0.2.3 (rsa 0.10.0 stable) : la PR 2a ne se fusionne pas avant le 3 décembre (règle des 7 jours) ; `kbkdf` 0.1.0-rc.1 accepté comme risque signalé.
- P0-T9a découpée : T9a1 (Dockerfile, tests non-root et taille) ; T9a2 (push GHCR, cosign, SBOM, Trivy) attend une décision de Bello (service externe, journal de transparence public).
- Les fils ne poussent que sur leur branche ; le garde-fou refuse docs/adr, SECURITY.md et les push forcés sans une carte de décision de Bello : poser la carte tôt.

## 8. Notes pour les tâches futures (issues des relectures)

- T6 (audit) : la fonction SECURITY DEFINER audit_append fixe SET search_path = pg_catalog, public, pg_temp ; REVOKE EXECUTE ... FROM PUBLIC puis GRANT au seul app_rw ; retirer TEMPORARY sur la base à PUBLIC (limite connue de T5a, vecteur classique de détournement de ce type de fonction). Un test pour chacun.
- T7b : limite de taille du corps des requêtes dès les premiers POST.
- T8 : request_id dans les journaux ; l'adaptateur getrandom s'ajoute à la liste autorisée du test ac_p0_t2_secret_rng_has_no_unlisted_implementation (relecture explicite) ; durée maximale de session (168 h) garantie par le code et testée.
- T9 : base créée avec OWNER migrator ; migrations exécutées en tant que migrator ; l'application se connecte en app_rw et refuse de démarrer si son rôle est superutilisateur ou propriétaire des tables ; deploy/dev/compose.yaml (authentification trust) interdit sur le VPS ; dans le conteneur, écoute sur 0.0.0.0 uniquement derrière Caddy ; image PostgreSQL trixie possible une fois la collation intégrée en place.
- P1 (emails) : la route qui affiche le HTML d'un email a sa propre CSP, plus stricte (sandbox). Le middleware actuel écrase toute CSP : exception explicite et testée pour cette seule route, jamais une CSP plus faible. ammonia et iframe sandbox, comme prévu.
- Test « colonnes suspectes » d'INV-9 : si une colonne légitime le déclenche (country_code par exemple), ajouter une liste d'exceptions nommées et justifiées ; ne jamais affaiblir l'expression régulière.
- P0-T8c : l'invitation d'amorçage n'a pas de créateur ; l'acceptation sans créateur n'est permise que tant qu'aucun agent n'existe (test par branche).
- P0-T8b : jeton CSRF lié à la session et rotation de la clé CSRF ; la couche session est la seule à appeler `Principal::new`.
- P0-T9b : refuser `http://` dans `public_origin` hors localhost ; migrations qui créent des rôles ou changent de propriétaire vers `audit_owner`/`audit_writer` exécutées en superutilisateur à l'amorçage seulement.
- PostgreSQL (règle de Bello, 2 déc. 2026, remplace « TLS vers PostgreSQL ») : aucune connexion en clair sur un réseau. Même machine : socket Unix seulement, `listen_addresses` vide, dossier du socket monté dans `app` et `postgres` seulement (0770). Autre machine : TLS `verify-full`. Toujours `scram-sha-256`, jamais `trust` hors développement.
- P1-T9a : la route de réponse et les pièces jointes ont leur propre limite de corps, plus haute que 1 Mio, testée.
- Toute erreur qui encapsule `sqlx::Error` ne garde que le SQLSTATE (le DETAIL peut contenir un email).
- HSTS preload : ne jamais inscrire un domaine sur hstspreload.org sans décision de Bello et de l'association.
- Montée de version de Rust : régénérer le .stderr de trybuild. PostgreSQL 19 : l'adopter à partir de 19.2.

## 9. Long terme : un outil utile à d'autres associations

Bello veut que l'outil serve aussi à d'autres associations, pas seulement à l'association. Rédiger l'ADR 0014 « Réutilisation par d'autres associations » et le faire valider par Bello, sur ces bases :
- Une instance par association (une installation, une base, ses propres secrets), pas de multi-tenant dans une même base : une fuite de données entre associations serait le pire bug possible, et chaque association reste seule responsable de ses données (RGPD plus simple). Un éventuel hébergement mutualisé se fera par instances séparées.
- Rien de spécifique à l'association dans le code : nom, logo, couleurs, domaine, adresses email, textes et règles du bot vont dans la configuration ou le contenu. Premier point concret : le préfixe « WS- » des numéros de conversation (P0-T2b) est codé en dur ; le rendre configurable (1 à 5 lettres majuscules, validé au démarrage) avant qu'une donnée réelle n'existe. Second point : les langues des agents sont un CHECK SQL (fr, ar, en) ; ajouter une langue ne devrait demander qu'un fichier de traduction, à revoir quand une 4e langue arrive.
- Garde-fous IA en paquets de règles configurables : le paquet « association musulmane » (ni horaires de prière, ni avis religieux, sujets sensibles toujours confiés à un humain) est activé par défaut, et il est utile à toute association musulmane.
- L'IA reste optionnelle : l'outil doit être complet sans IA ; chaque association apporte sa clé et choisit son fournisseur (option UE).
- Installation et mises à jour simples pour des bénévoles non techniques : une commande, sauvegarde automatique avant chaque migration, documentation d'exploitation en français.
- Licence AGPL proposée (ADR 0010, en attente de l'association) : les améliorations restent ouvertes à toutes les associations. Dépôt public plus tard, sur décision de Bello.
- Les intégrations propres à l'association (comptes des mosquées, application) seront des adaptateurs optionnels, jamais dans le cœur.

Ne pas ralentir P0 et P1 pour cela : appliquer la règle « rien en dur », sans construire de plateforme générique avant qu'une deuxième association ne le demande.

## 10. En attente côté Bello

Activer la 2FA sur GitHub ; installer l'application Renovate (facultatif) ; désactiver « Votre ordinateur » dans les réglages du projet ; poser à l'association les questions 5 à 15 (fournisseur de la boîte support, canaux et SDK, volumes, licence AGPL, dépôt public, mainteneurs, lecteurs) ; boîte de test Infomaniak supporttest@example.org à la fin de P1 ; mise à jour du VPS après livraison ; vérifier que le paquet GHCR `waqf-support` est privé ; supprimer la branche `claude/deny-pin-project-lite` (fusionnée dans #33). Les lui rappeler au bon moment, pas à chaque message.

## 11. Budget

Les crédits cloud du projet (environ 83 US$) expirent le 2 décembre 2026 à 14 h 44, heure de Paris. D'ici là : fils en parallèle (Opus 5.5 effort élevé pour le cœur et la sécurité, Sonnet 5.5 pour le simple). Ensuite : abonnement Pro et ses limites, un seul fil actif à la fois (demande de Bello, 2 décembre, 18 h 49), suivre le chemin critique (T3 puis T4 ; T5, T6, T8, T9) et garder la qualité plutôt que la vitesse.
