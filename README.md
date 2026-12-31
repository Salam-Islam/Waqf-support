# Waqf Support

[![Licence : AGPL-3.0](https://img.shields.io/badge/licence-AGPL--3.0-blue)](LICENSE)

**L'outil de support d'une association.** Une boîte partagée où une équipe de bénévoles répond aux personnes qui lui écrivent,
en français, en arabe et en anglais, avec un bot, un formulaire et un centre d'aide pour son site. L'association l'héberge
elle-même : ses données restent sur son serveur.

![Une demande ouverte dans Waqf Support : la file des demandes à gauche, le message du contact au centre, la réponse en cours à droite](docs/images/apercu-demande-fr.png)

> **En construction.** L'outil tourne sur un serveur de recette avec des données inventées. Il n'est pas encore en
> production : ce qui manque est listé plus bas, sans détour.

## Pourquoi

Le projet est né dans un Waqf qui aide les musulmans à connaître les horaires de prière de leur mosquée. Son équipe de
support, cinq ou six bénévoles, traite environ 3 000 demandes par mois sur un outil commercial facturé par siège. Waqf
Support vise trois choses :

- **ne perdre aucune demande** : chaque email reçu est conservé, rattaché au bon échange et suivi jusqu'à sa réponse ;
- **faire gagner du temps aux bénévoles** : une interface sobre, pensée pour le clavier, en trois langues dont l'arabe ;
- **garder la maîtrise** : code ouvert, hébergement au choix, aucun fournisseur imposé.

Il est écrit pour être repris par d'autres associations.

## Ce que l'outil fait déjà

**Pour l'équipe**

- **Recevoir** : relève d'une boîte mail ordinaire (IMAP) ; chaque email est d'abord rangé tel quel, puis rattaché à la bonne
  demande. Un rapprochement quotidien compare la boîte et l'outil, et signale tout écart.
- **Lire comme une discussion, sans risque** : contenu HTML nettoyé et isolé, images reconstruites par un service sans réseau,
  expéditeurs douteux signalés, échanges précédents de la même personne à portée de clic.
- **S'organiser** : assignation, priorité, étiquettes, mise en pause ; notes internes avec mentions ; répartition automatique
  réglable ; vues « en retard » et « bientôt en retard » ; recherche avec filtres, arabe normalisé, gestes en lot.
- **Répondre** : réponses types multilingues avec leurs actions, fichiers joints, mise en forme, brouillon gardé, annulation
  pendant un délai réglable, envoi vérifié et relancé si besoin. On voit quand un collègue lit ou écrit sur la même demande.
- **Travailler au clavier** : palette de commandes, raccourcis, et une barre où l'on tape un ordre (« je prends »,
  « réponse type Colis perdu »). L'outil prépare le geste, une personne le valide ; cette barre ne passe par aucune IA.
- **Suivre** : l'écran change en direct ; avis par email, avec heures calmes et résumé quotidien au choix ; chiffres de l'équipe et
  export (à activer sur le serveur).

**Pour le public** (éteint au départ ; formulaire, centre d'aide et bot s'allument à l'écran ; le bot demande en plus un secret sur le serveur)

- **Un bouton « Aide »** à poser sur un site : bulletins d'incident, recherche, bot, puis formulaire avec fichiers et page de suivi.
- **Un bot à boutons**, sans IA : l'équipe le dessine dans un éditeur visuel, l'essaie sur un faux site, le fait relire, le met en
  ligne et revient en arrière en un geste.
- **Un centre d'aide** : articles versionnés et traduits, relecture avant publication, bulletins, avis des visiteurs.

**Pour l'administration**

- **Quatre rôles** (lecteur, agent, administrateur, propriétaire) et des droits en plus, pour une durée choisie. Connexion par clé
  d'accès (empreinte, visage ou clé de sécurité), sans mot de passe, redemandée pour les gestes sensibles.
- **Réglable à l'écran**, pour une personne seule comme pour une équipe : nom de l'outil, délais, conservation, signature,
  répartition, envoi des emails, pages publiques.
- **Données personnelles** : export et effacement d'une personne, durées de conservation, politique de confidentialité à jour des réglages.
- **Garder la main** : copie complète des données, import sur un autre serveur, journal d'audit chaîné que l'application elle-même
  ne peut ni modifier ni effacer.
- **IA facultative, éteinte au départ** : un modèle local propose un brouillon à partir des réponses et des articles de l'équipe ;
  l'agent le relit et l'envoie lui-même. Il n'envoie, ne modifie et ne supprime jamais rien.

L'interface existe en français, en anglais et en arabe (de droite à gauche), en clair et en sombre :

<p align="center"><img src="docs/images/apercu-demande-ar.png" width="720" alt="La même demande en arabe, de droite à gauche"></p>

## Feuille de route

**Avant la mise en production**

- [ ] Publier une version numérotée qui contient ce que décrivent les guides (la 0.9.0 est plus ancienne)
- [ ] Une copie des sauvegardes hors du serveur réglée et relue en vrai (la fonction existe, éteinte tant qu'aucun stockage n'est donné)
- [ ] Alerte automatique depuis une autre machine quand une tâche s'arrête ou qu'un email se perd (la sonde existe, personne n'est encore prévenu)
- [ ] Test d'intrusion, et exercice de restauration sur une machine neuve
- [ ] Essai en parallèle de l'outil actuel, avec de vrais bénévoles, dont un arabophone

**Ensuite** : traduction et résumé par l'IA, commandes dictées à la voix.

Le détail, tâche par tâche : [`docs/PLAN.md`](docs/PLAN.md).

## Architecture

![Vue d'ensemble : l'équipe et les visiteurs passent par Caddy vers les pages web ; la boîte mail est relevée par les tâches de fond à travers un filtre de sortie ; base PostgreSQL, fichiers et service d'images isolé à droite](docs/schemas/vue-ensemble.svg)

Un seul programme, une seule base de données, sur un seul serveur. Il n'y a ni Redis, ni file de messages, ni
microservice, et c'est voulu : pour quelques milliers de demandes par mois, chaque service de plus est une chose de plus à
sécuriser, à sauvegarder et à réparer, par des bénévoles. Rails 8 a fait le même choix pour ses files de tâches, comme Oban
(Elixir) et River (Go), qui font de PostgreSQL une file fiable.

**Ne perdre aucun message** : chaque étape s'écrit avant la suivante, et chaque panne a sa réponse prévue.

![Vie d'un email en deux bandes, réception puis réponse, cinq étapes chacune, avec sous chaque étape ce qui se passe en cas de panne](docs/schemas/vie-email.svg)

Les choix qui comptent :

| Choix | Pourquoi |
|---|---|
| Un monolithe modulaire en Rust | un seul binaire à livrer ; les erreurs de mémoire et une grande partie des bugs sont refusées à la compilation |
| PostgreSQL pour tout, y compris la file d'envoi | la décision et l'email à envoyer sont écrits dans la même transaction : un email ne peut pas être « décidé puis oublié » |
| Un cœur métier pur, sans accès réseau ni horloge | les règles se testent sans base ni serveur ; la machine à états des demandes est prouvée formellement (Kani) |
| Pages rendues par le serveur (htmx) | pas d'application JavaScript lourde à maintenir ; l'interface reste rapide sur un vieux portable |
| Droits vérifiés par le compilateur | une action sensible exige une preuve de droit que seule la couche d'autorisation sait fabriquer |
| Base, images et secrets cloisonnés | la base n'a aucun accès réseau ; le service qui ouvre les images reçues n'a ni réseau ni secret |

Chaque choix est argumenté dans un [registre de décisions](docs/adr/) (ADR) et un [journal](docs/DECISIONS.md).
Les autres schémas (chaîne de livraison, réception d'un email, réponse, états d'une demande, tables, droits SQL, droits des personnes)
sont dans [`docs/SCHEMAS.md`](docs/SCHEMAS.md). Des tests comparent au code les services, les réseaux, les modules, les tâches et les tables dessinés.

## Sécurité

- Connexion par passkey uniquement ; sessions bornées, protection contre la falsification de requêtes, limites de débit.
- Droits recalculés à chaque requête depuis le rôle ; seul le propriétaire, nommé par une commande sur le serveur, peut gérer les administrateurs.
- L'application ne peut ni modifier le schéma de la base, ni réécrire son journal d'audit.
- L'application n'est jointe qu'en HTTPS et ne sort vers Internet que pour le courrier.
- Chaque version est une image signée et analysée ; la livraison refuse une image non signée et revient seule en arrière si elle échoue.
- Les dépendances sont contrôlées (licence, alertes de sécurité, trois jours d'ancienneté au moins).

Modèle de menaces et règles : [`docs/SECURITY.md`](docs/SECURITY.md).

## Qualité

Chaque modification passe par une revue et une intégration continue qui exécute : les tests sur un vrai PostgreSQL, les
tests de bout en bout dans un navigateur, des tests de mutation sur le code modifié, les preuves formelles, la recherche de
secrets et l'analyse de l'image. Méthode : [`docs/TESTING.md`](docs/TESTING.md).

## Installer et développer

Tant que la dernière version numérotée est la 0.9.0, lire d'abord l'avertissement en tête du guide. Il faut une machine virtuelle Debian 13 ou Ubuntu LTS (chez AWS, OVHcloud, Hetzner ou un autre hébergeur), un nom de domaine et une boîte mail.
Une commande contrôle la machine, la prépare, vérifie la signature de l'image et démarre l'application. L'image est encore privée :
un accès se demande au responsable du projet.

![Déploiement sur une machine virtuelle : pare-feu de l'hébergeur, pare-feu de la machine, quatre conteneurs, disque de la machine, boîte mail et registre d'images à l'extérieur](docs/schemas/deploiement-vm.svg)

- **Installer** : [`docs/INSTALLER.md`](docs/INSTALLER.md), guide pas à pas, cas d'AWS compris. Exploiter ensuite : [`docs/OPERATIONS.md`](docs/OPERATIONS.md).
- **Poser le formulaire sur un site** : [`docs/INTEGRATION.md`](docs/INTEGRATION.md).
- **Développer** : il faut Rust stable, Docker et [`just`](https://github.com/casey/just).

```sh
just db-up      # démarre la base de développement
just check      # tout ce que la CI vérifie : format, lints, tests, dépendances
```

Les règles du dépôt sont dans [`CLAUDE.md`](CLAUDE.md) : le code est écrit avec l'aide d'une IA, sous ces règles et
avec une revue à chaque modification.

## Sources d'inspiration

Certaines idées viennent d'autres outils de support open source sous la même licence AGPL-3.0, que nous remercions :
[answel](https://github.com/kirako-ai/answel-source) (Kirako) et Opencom, dont answel est la suite. Nous en reprenons des
idées et des contrats (bac à sable de l'IA, rapport des demandes non couvertes, traduction à double texte, clé
d'idempotence, inventaire des routes publiques), réécrits en Rust ; chaque emprunt est cité dans la tâche de
[`docs/PLAN.md`](docs/PLAN.md) qui le réalise.

## Licence

[GNU Affero General Public License v3.0](LICENSE). Chacun peut utiliser, modifier et redistribuer ce code ; qui le fait
tourner comme service en ligne pour d'autres doit aussi leur donner le code source, modifications comprises. Les
améliorations restent ainsi ouvertes, au profit de toutes les associations.
