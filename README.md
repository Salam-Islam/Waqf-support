# Waqf Support

[![Licence : AGPL-3.0](https://img.shields.io/badge/licence-AGPL--3.0-blue)](LICENSE)

**L'outil de support par email d'une association.** Une boîte partagée où une équipe de bénévoles répond aux mosquées et
aux fidèles, en français, en arabe et en anglais. L'association l'héberge elle-même : ses données ne quittent pas son serveur.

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

- **Recevoir** : relève d'une boîte mail ordinaire (IMAP) ; chaque email est d'abord rangé tel quel, puis rattaché à la bonne demande.
- **Lire sans risque** : contenu HTML nettoyé et isolé, images reconstruites par un service sans réseau, expéditeurs douteux signalés.
- **Organiser** : boîtes « à moi », « non assignées », « en attente » ; assignation, priorité, étiquettes, report à plus tard ;
  recherche par mots avec filtres (étiquette, agent, langue, ancienneté…) et gestes en lot sur les résultats.
- **Répondre** : réponses types rédigées en plusieurs langues et insérées au clavier, avec leurs actions (étiquette, assignation,
  statut) ; mise en forme simple, aperçu de l'email, brouillon gardé, annulation possible pendant un délai réglable, envoi vérifié
  et relancé si besoin. On voit quand un collègue lit ou écrit sur la même demande.
- **Travailler au clavier** : palette de commandes, raccourcis, et une barre où l'on tape un ordre (« je prends », « réponse type Colis perdu ») ;
  l'outil prépare le geste, une personne le valide. Cette barre ne passe par aucune IA.
- **Gérer l'équipe** : quatre rôles (lecteur, agent, administrateur, propriétaire) et des droits en plus, cochés pour une durée
  choisie ; invitations, désactivation d'un compte, page « Qui peut quoi ». Chaque changement est annoncé par email à la personne.
- **Se connecter** : par passkey (empreinte, visage ou clé de sécurité), sans mot de passe ; codes de secours ; la passkey est
  redemandée pour les gestes sensibles.
- **Garder une trace** : journal d'audit chaîné, que l'application elle-même ne peut ni modifier ni effacer.

L'interface existe en français, en anglais et en arabe (de droite à gauche), en clair et en sombre :

<p align="center"><img src="docs/images/apercu-demande-ar.png" width="720" alt="La même demande en arabe, de droite à gauche"></p>

## Feuille de route

**Avant la mise en production**

- [ ] Copie chiffrée des sauvegardes hors du serveur (aujourd'hui, elles sont sur le même serveur que la base)
- [ ] Alerte automatique quand une tâche de fond s'arrête ou qu'un email se perd (la sonde existe, personne n'est encore prévenu)
- [ ] Notes internes entre bénévoles, recherche plein texte (avec l'arabe normalisé)
- [ ] Pièces jointes consultables à l'écran, avec analyse antivirus
- [ ] Mise à jour de l'écran en temps réel quand un collègue agit (aujourd'hui, seule la présence est relue toutes les 10 secondes)
- [ ] Clôture automatique des demandes restées sans réponse
- [ ] Effacement d'un contact sur demande (RGPD)
- [ ] Deux semaines d'essai en parallèle de l'outil actuel, avec deux bénévoles, dont un arabophone

**Ensuite** : formulaire de contact sur le site et dans l'application mobile, centre d'aide, bot qui oriente vers la bonne
réponse (ses règles, sa mise en ligne et son retour arrière existent déjà côté serveur ; il lui manque son éditeur et le
formulaire qui le montre), suggestions de réponse par IA toujours relues par un humain, commandes dictées à la voix.

Le détail, tâche par tâche : [`docs/PLAN.md`](docs/PLAN.md).

## Architecture

```mermaid
flowchart LR
  contact["Fidèles et mosquées"]
  agent["Bénévoles du support<br/>navigateur, passkey"]
  mailbox[("Boîte mail du support<br/>IMAP et SMTP")]

  subgraph server["Serveur de l'association (Docker Compose)"]
    caddy["Caddy<br/>HTTPS"]
    app["Waqf Support<br/>pages web et tâches de fond"]
    db[("PostgreSQL<br/>données et file d'envoi")]
    render["render<br/>images reçues, isolées"]
  end

  contact <-->|email| mailbox
  agent -->|HTTPS| caddy
  caddy --> app
  app --> db
  app <--> render
  app <-->|"relève et envoi"| mailbox
```

Un seul programme, une seule base de données, sur un seul serveur. Il n'y a ni Redis, ni file de messages, ni
microservice, et c'est voulu : pour quelques milliers de demandes par mois, chaque service de plus est une chose de plus à
sécuriser, à sauvegarder et à réparer, par des bénévoles. C'est la voie que suivent aujourd'hui des équipes réputées :
Rails 8 a remplacé Redis par la base de données pour ses files de tâches, et des outils comme Oban (Elixir) ou River (Go)
font de PostgreSQL une file fiable.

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
Les schémas détaillés (réception d'un email, réponse, états d'une demande, modèle de données, droits SQL, livraison, rôles et
droits des personnes) sont
dans [`docs/SCHEMAS.md`](docs/SCHEMAS.md) ; des tests vérifient qu'ils restent fidèles au code.

## Sécurité

- Connexion par passkey uniquement ; sessions bornées, protection contre la falsification de requêtes, limites de débit.
- Droits recalculés à chaque requête depuis le rôle ; seul le propriétaire, nommé par une commande sur le serveur, peut gérer les administrateurs.
- L'application ne peut ni modifier le schéma de la base, ni réécrire son journal d'audit.
- Le serveur n'accepte que HTTPS et ne sort vers Internet que pour le courrier.
- Chaque version est une image signée et analysée ; la livraison refuse une image non signée et revient seule en arrière si elle échoue.
- Les dépendances sont contrôlées (licence, alertes de sécurité, trois jours d'ancienneté au moins).

Modèle de menaces et règles : [`docs/SECURITY.md`](docs/SECURITY.md).

## Qualité

Chaque modification passe par une revue et une intégration continue qui exécute : les tests sur un vrai PostgreSQL, les
tests de bout en bout dans un navigateur, des tests de mutation sur le code modifié, les preuves formelles, la recherche de
secrets et l'analyse de l'image. Méthode : [`docs/TESTING.md`](docs/TESTING.md).

## Installer et développer

- **Installer dans votre organisation** : [`docs/INSTALLER.md`](docs/INSTALLER.md), guide court (une machine Debian, un nom de domaine, une boîte mail). Détail : [`docs/OPERATIONS.md`](docs/OPERATIONS.md).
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
