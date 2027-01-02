# Mettre en production : la liste, dans l'ordre

Pour l'équipe qui héberge l'outil, et pour le propriétaire du projet. Chaque ligne dit qui agit, quoi faire et **la preuve à garder**.
Les étapes se suivent : aucune vraie boîte n'est branchée avant la fin de l'étape 5 (porte de production, PLAN P8-T0).
Le détail des commandes reste dans les guides cités ; ici, seulement l'ordre et les preuves.

**Qui** : **H**, l'équipe qui héberge (serveur, domaine, sauvegardes) ; **P**, le propriétaire dans l'application ; **R**, la personne
responsable des données dans l'association. Une même personne peut tenir plusieurs rôles.

Une seule pile sert partout, pour l'essai comme pour la production : `deploy/stack`, posée par `deploy/install.sh`. Il n'y a pas de fichier
« de production » à part. Dans un cluster, c'est le chart de [`KUBERNETES.md`](KUBERNETES.md) : mêmes étapes, commandes de ce guide.

## Ce qui manque encore (2 janvier 2027)

À savoir avant de fixer une date. Tant que les quatre premières lignes sont ouvertes, aucune vraie boîte n'est branchée.

| Manque | Qui peut le lever |
|---|---|
| Alerte depuis une autre machine : l'outil est prêt (`sudo waqf watch`), il reste à choisir la machine ou le service qui préviendra (3.4). Dans un cluster, seul `/healthz` se surveille pour l'instant (P2-T7c) | H |
| Restauration complète sur une machine neuve : réussie sur des machines d'essai le 2 janvier 2027, à rejouer avec le vrai stockage et le vrai coffre (4.5) | H |
| Test d'intrusion (P8-T1) | P |
| Sauvegarde de la base une fois par nuit : une panne du disque peut perdre **jusqu'à un jour** de travail de l'équipe, alors que l'objectif écrit est de 15 minutes. Les emails reçus se relisent depuis la boîte, pas les réponses, notes et statuts. L'accepter par écrit, ou attendre P2-T7d | P décide |
| Image encore privée : chaque serveur a besoin d'un accès en lecture, qui expire ([`INSTALLER.md`](INSTALLER.md), « Accès à l'image ») | P |
| Installation chez AWS : écrite, jamais essayée | H |
| Un vrai bot au public : attend P5-T3c4. Le laisser éteint | le projet |

## 1. Décider

| N° | Quoi | Qui | Preuve |
|---|---|---|---|
| 1.1 | Accord écrit de l'association sur l'outil, l'hébergeur et les données traitées | R | document signé, daté |
| 1.2 | Taille de la machine, d'après le tableau ci-dessous | H | taille notée, avec les options choisies |
| 1.3 | Nom de domaine **définitif** : en changer oblige chacun à refaire sa clé d'accès | P | nom écrit |
| 1.4 | Second fournisseur pour la copie des sauvegardes, dans l'Union européenne | H, P (dépense) | compte ouvert, double authentification allumée |
| 1.5 | Perte acceptée en cas de panne du disque : un jour, ou moins (P2-T7d) | P | décision écrite |
| 1.6 | Deux personnes joignables en cas d'incident, et par quel moyen | H, P | noms gardés hors du dépôt, qui est public |

### Quelle taille de machine

| Ce qui tourne sur la machine | Mémoire vue en charge | Machine conseillée |
|---|---|---|
| L'outil seul | 0,7 Gio | 4 Go au moins, 8 Go conseillés |
| avec l'antivirus des pièces jointes | 1,9 Gio | 8 Go |
| avec la voix de « Demander » | 1,1 Gio | 8 Go |
| avec un modèle d'IA local (Gemma 4 E4B) | 8,3 Gio | 16 Go |
| avec l'antivirus et l'IA locale | 9,5 Gio | 16 Go, sans rien d'autre dessus |

**D'où viennent ces chiffres.** Mesure du 2 janvier 2027, version 0.10.0, vrais conteneurs de `deploy/stack`, sur une machine de
développement (4 cœurs, 16 Go) : **ce n'est pas un vrai serveur**, et le système lui-même n'est pas compté. Données inventées : 36 000
demandes, 60 pages par seconde, 300 emails reçus d'un coup. La première ligne est le plus haut total vu d'un coup ; les autres y ajoutent le plus haut de chaque option.

| Conteneur | Au repos | Le plus haut vu | Plafond posé |
|---|---|---|---|
| `postgres` | 0,5 Gio | 0,6 Gio | 1 Gio |
| `app` | 15 Mio | 90 Mio | 1 Gio |
| `render` | 2 Mio | 0,1 Gio ; 0,77 Gio lors d'une mesure plus ancienne, avec une image plus lourde | 1,5 Gio |
| `caddy` | 12 Mio | 14 Mio | 0,25 Gio |
| `clamd` et `freshclam` (antivirus) | 1 Gio | 1,2 Gio (fichiers de 25 Mo) | 2,5 Gio |
| `voice` (voix de « Demander », whisper small ; mesuré à part le même jour) | 0,37 Gio | 0,37 Gio | 0,75 Gio |
| modèle local (llama.cpp, fichier de 4,6 Gio) | 7,3 Gio | 7,6 Gio | aucun : il n'est pas dans la pile |

- Les plafonds de l'outil seul font 3,75 Gio, et 6,25 Gio avec l'antivirus : la taille conseillée garde cette marge.
- Le modèle local prend aussi le processeur. Sa vitesse n'a **pas** été jugée ici : l'essayer sur la vraie machine, ou le mettre sur un serveur à
  part. L'IA est éteinte au départ, et l'outil marche sans elle.
- Disque : 15 Gio libres au moins pour installer. Compter ensuite les pièces jointes reçues (gardées 90 jours) et 14 jours de sauvegardes.
  Alerte à poser à 80 %.
- À refaire sur la vraie machine après une semaine : `free -m` et `docker stats --no-stream`.

## 2. Installer la machine

| N° | Quoi | Qui | Comment | Preuve |
|---|---|---|---|---|
| 2.1 | Machine neuve, réservée à l'outil, et enregistrement DNS | H | [`INSTALLER.md`](INSTALLER.md), « Ce qu'il faut » | `sudo bash waqf-support/deploy/install.sh --check` sans « à corriger » |
| 2.2 | Installer la dernière version numérotée | H | `sudo bash waqf-support/deploy/install.sh` | `sudo waqf status` nomme la version et ne signale que la sauvegarde absente |
| 2.3 | Fermer ce qui n'est pas public : seuls les ports 80 et 443 le sont ; SSH par un VPN, ou depuis des adresses connues | H | SECURITY §10 | depuis une autre connexion, le port 22 ne répond pas |
| 2.4 | Première clé d'accès du propriétaire, codes de secours rangés hors ligne | P | lien donné par l'installation | connexion réussie |
| 2.5 | « Mise en route » jusqu'à la boîte mail, **sans brancher la vraie boîte** | P | à l'écran | étapes cochées |

## 3. Protéger

| N° | Quoi | Qui | Comment | Preuve |
|---|---|---|---|---|
| 3.1 | Première sauvegarde | H | `sudo waqf backup` | `sudo waqf status` : « Tout va bien. » |
| 3.2 | Copie chiffrée hors du serveur | H | OPERATIONS §3, « Copie hors du serveur » : clé, espace verrouillé, puis `sudo waqf offsite` | chez le fournisseur, un objet affiche son verrou de 30 jours |
| 3.3 | Ranger à part, hors du serveur : la clé privée de la copie, `reply_key`, `ip_hash_key`, les mots de passe des boîtes. **Sans eux, la copie ne suffit pas** | H | coffre de mots de passe et second support | une seconde personne a ouvert le coffre |
| 3.4 | Alerte depuis une autre machine : elle attend un appel régulier de ce serveur, et lit `https://<domaine>/healthz` | H | OPERATIONS §4, « Alerte extérieure », puis `sudo waqf watch` | fausse alerte reçue, puis une vraie après un arrêt volontaire de `caddy` |
| 3.5 | Qui reçoit l'alerte, et qui la remplace | H | réglages de l'outil de surveillance | les deux personnes ont reçu la fausse alerte |
| 3.6 | Antivirus, si la taille de la machine le permet | H | OPERATIONS §2, « Installer l'antivirus » | `waqf-compose ps clamd` : « healthy » |
| 3.7 | Mises à jour : prévenir, ou installer seul | P | « Réglages », « Mises à jour » | choix enregistré |

## 4. Éprouver, avec une boîte d'essai

Une boîte d'essai chez **le même fournisseur** que la vraie, et des messages inventés.

| N° | Quoi | Qui | Comment | Preuve |
|---|---|---|---|---|
| 4.1 | Brancher la boîte d'essai, recevoir un message, y répondre | P, H | [`INSTALLER.md`](INSTALLER.md), « Brancher la boîte mail », puis OPERATIONS §2, « Activer l'envoi des réponses » | réponse reçue hors des indésirables ; la réponse à la réponse revient dans la même demande |
| 4.2 | Serveur de confiance du fournisseur (`authserv_id`), avec l'essai du faux en-tête | H | OPERATIONS §2, « Mise en service d'une boîte » | résultat de l'essai noté ; un vrai message n'affiche plus « expéditeur non authentifié » |
| 4.3 | Email canari | P | « Réglages », « Envoi des emails » | vingt minutes après, `sudo waqf status` sans alerte |
| 4.4 | Empreinte du journal d'audit, vers une adresse que le serveur ne peut pas modifier | H, P | OPERATIONS §2, « Activer l'empreinte quotidienne de l'audit » | premier email reçu, puis `audit-check` répond « conforme » (OPERATIONS §4) |
| 4.5 | **Tout perdre, puis tout remettre** : machine neuve, à partir de la copie hors du serveur et du coffre seulement | H | OPERATIONS §3, « Exercice : tout perdre, tout remettre » (`sudo waqf restore --exercise`) | « EXERCICE RÉUSSI » et coffre complet ; mêmes demandes, dernier message présent, durée notée (objectif : 4 heures) |
| 4.6 | Mettre à jour et revenir en arrière, dès qu'une version plus récente existe | H | `sudo waqf update`, puis `sudo waqf rollback` | `sudo waqf status` bon après chacun |
| 4.7 | Test d'intrusion, puis corrections | P | SECURITY §15 | rapport sans faille haute ouverte |

Après 4.5, effacer la machine d'exercice : elle contient les données en clair. Avec un autre nom de domaine que le vrai, `sudo waqf domain` d'abord :
sinon les clés d'accès n'ouvrent rien (OPERATIONS §3).

**Refaire l'exercice chaque mois, toujours avec `--exercise`.** Une fois la vraie boîte en service, la copie la contient : sans ce mot, la machine
d'exercice la relèverait et enverrait ses propres annonces, sondes et empreintes, qui deviendraient de fausses demandes en production.
Par prudence, fermer aussi chez l'hébergeur ses sorties vers les ports 465, 587 et 993, et n'y mettre aucune boîte en service.

## 5. Comptes et données

| N° | Quoi | Qui | Comment | Preuve |
|---|---|---|---|---|
| 5.1 | Un second propriétaire et au moins deux administrateurs | H, P | page « Équipe » pour inviter ; puis `owner-add` sur le serveur pour le second propriétaire (OPERATIONS §2) | page « Équipe » relue |
| 5.2 | Double authentification pour qui peut modifier le code ou publier une version, et branche `main` protégée | P, ou H avec sa propre copie du dépôt | réglages GitHub | les deux réglages relus à deux |
| 5.3 | Page « Association et confidentialité » remplie, hébergeur et fournisseur de la copie compris | R, P | « Réglages » ; âge maximal d'une sauvegarde : 35 jours au moins | la politique s'ouvre en FR, AR et EN sans être connecté |
| 5.4 | Avis d'un juriste sur la politique : des messages peuvent révéler une conviction religieuse (RGPD, article 9) | R | SECURITY §7 | avis écrit |
| 5.5 | Registre des traitements, et contrat de sous-traitance avec l'hébergeur, le fournisseur de la copie et celui des emails | R | SECURITY §7 | registre daté, contrats rangés |
| 5.6 | Durées de conservation choisies | R, P | « Réglages », « Délais et conservation » | valeurs enregistrées, identiques à celles de la politique |
| 5.7 | Avant d'allumer l'IA seulement : analyse d'impact (AIPD) | R | SECURITY §7 | document daté ; sinon, IA éteinte |
| 5.8 | Chaque agent s'est connecté et a traité au moins 5 demandes inventées | P | boîte d'essai | liste cochée |

## 6. Ouvrir, en parallèle de l'ancien outil

| N° | Quoi | Qui | Comment | Preuve |
|---|---|---|---|---|
| 6.1 | SPF, DKIM et DMARC du vrai domaine | H | EMAIL §4.3 ; `dig +short TXT _dmarc.<domaine>` | un message envoyé par la vraie boîte affiche `spf=pass`, `dkim=pass` et `dmarc=pass` chez son destinataire |
| 6.2 | Exporter et archiver, chiffré, tout l'ancien outil (articles, réponses types, historique) | P, R | [`MIGRATION_INTERCOM.md`](MIGRATION_INTERCOM.md) §1 et §3 | une archive relue par une seconde personne |
| 6.3 | Ajouter la vraie boîte **hors service**, la mettre en marche parallèle, régler son `authserv_id` (comme en 4.2), et seulement ensuite la mettre en service | H, P | OPERATIONS §2, « Marche parallèle d'une boîte » | la commande répond « marche parallèle » ; une réponse d'essai affiche « retenue, non envoyée » |
| 6.4 | Comparer chaque jour, de 2 à 4 semaines | P | page des écarts, `/admin/gaps` | 14 jours de suite sans email perdu |
| 6.5 | Décider d'ouvrir ou non | P, R | critères de [`MIGRATION_INTERCOM.md`](MIGRATION_INTERCOM.md) §4 | décision écrite |
| 6.6 | Clore dans l'outil les demandes auxquelles l'ancien outil a déjà répondu : une réponse retenue ne change pas leur état, et quelqu'un pourrait répondre une seconde fois. Ce qui reste ouvert dans l'ancien outil s'y termine | P | liste « Libres » et demandes de chacun | il ne reste que des demandes sans réponse |
| 6.7 | Débrancher l'ancien outil de la boîte, **puis** rallumer l'envoi | H | `mailbox-send-mode … live` (OPERATIONS §2) | première vraie réponse reçue par une personne prévenue |
| 6.8 | Formulaire du site, puis redirections de l'ancien centre d'aide | P, H | [`INTEGRATION.md`](INTEGRATION.md) ; MIGRATION_INTERCOM §3 | un message du site devient une demande |
| 6.9 | Observer 30 jours avant de résilier l'ancien outil | P | `/admin/gaps` et `sudo waqf status` | rien d'inexpliqué ; l'archive de 6.2 se relit |

**Revenir en arrière.** Jusqu'à 6.6, rien à défaire : l'ancien outil sert toujours. Après, remettre la boîte en marche parallèle, puis rebrancher
l'ancien outil : les deux ne doivent jamais répondre ensemble. Remettre aussi l'ancien script sur le site, car le formulaire ne marche pas en marche parallèle.

## 7. Ensuite

| Quand | Quoi | Où |
|---|---|---|
| Chaque jour | La page des écarts ; `sudo waqf status` si l'alerte extérieure n'est pas réglée | OPERATIONS §4 |
| Chaque mois | Restauration complète (4.5, sorties vers le courrier fermées **avant**) ; une vérification de l'audit | OPERATIONS §3 et §4 |
| 35 jours après 3.2 | Les copies du premier jour ont disparu chez le fournisseur | OPERATIONS §3 |
| Chaque trimestre | Revue des accès, page « Équipe » | SECURITY §15 |
| À chaque version | Lire « À faire avant » et « Retour arrière » | [`VERSIONS.md`](VERSIONS.md) |
| En cas d'incident | Fiches R1 à R7 | OPERATIONS §6 |
