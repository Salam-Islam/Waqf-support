# Waqf Support

Une boîte de support partagée, par email, pour une association à but non lucratif (un Waqf). Des bénévoles y répondent
aux mosquées et aux fidèles, en français, en arabe (de droite à gauche) et en anglais. Le projet est auto-hébergé, sans
fournisseur imposé, et pensé pour être repris par d'autres associations.

> **État : en construction, pas encore en production.** Une pile de recette (staging) tourne. Cette page dit ce qui
> existe aujourd'hui et ce qui manque encore, sans embellir. Pourquoi le projet existe : [`docs/VISION.md`](docs/VISION.md).

## Ce que l'outil fait aujourd'hui

- **Recevoir** : relève d'une boîte mail (IMAP), chaque email rangé tel que reçu avant tout traitement, puis rattaché à la
  bonne demande. Le HTML est nettoyé et affiché dans un cadre isolé ; les images jointes sont recopiées par un service sans réseau.
- **Traiter** : liste des demandes, assignation, statut, priorité, report à plus tard, étiquettes.
- **Répondre** : réponse par email avec annulation possible pendant 10 secondes, relances bornées, résultat d'envoi vérifié.
- **Se connecter** : passkeys uniquement (pas de mot de passe), codes de secours, invitations.
- **Rendre des comptes** : journal d'audit chaîné que l'application ne peut ni modifier ni effacer.

Pas encore construit : widget et centre d'aide, base de connaissances, bot, assistance par IA, recherche, notes internes,
consultation des pièces jointes à l'écran, mise à jour de l'écran en temps réel. Le détail est dans [`docs/PLAN.md`](docs/PLAN.md).

## Architecture

Quatre briques, sur un seul serveur :

| Brique | Rôle |
|---|---|
| **Caddy** | proxy HTTPS, seul point d'entrée public |
| **`app`** | un seul binaire Rust : les pages web et les tâches de fond |
| **PostgreSQL 18** | toutes les données, y compris la file d'envoi ; aucun accès réseau |
| **`render`** | recopie les images reçues ; ni réseau, ni secret |

Il n'y a ni Redis, ni file de messages, ni moteur de recherche, ni microservice. C'est un choix : pour quelques
milliers de demandes par mois et une équipe de bénévoles, chaque service en plus est une chose de plus à sécuriser, à
sauvegarder et à réparer. La file d'envoi est une table PostgreSQL (`outbox`), écrite dans la même transaction que la
décision qui la provoque : un email ne peut pas être « décidé mais jamais mis en file ».

Les trois schémas ci-dessous décrivent ce qui existe dans le code, pas la cible. Ils viennent de
[`docs/SCHEMAS.md`](docs/SCHEMAS.md), qui détaille aussi la réception d'un email, la réponse d'un agent, la machine à
états, le modèle de données, les rôles SQL et la livraison.

### 1. Qui parle à quoi

```mermaid
flowchart LR
  contact["Fidèle ou mosquée"]
  mailbox[("Boîte mail du support<br/>chez un fournisseur")]
  agent["Agent bénévole<br/>navigateur, passkey"]
  ws["Waqf Support<br/>un serveur, un binaire, une base"]
  widget["Widget et centre d'aide"]
  llm["Modèle de langue"]

  contact <-->|email| mailbox
  ws -->|"relève (IMAP)"| mailbox
  ws -->|"envoi (SMTP)"| mailbox
  agent -->|HTTPS| ws
  widget -.->|prévu| ws
  ws -.->|prévu| llm
```

Trait plein : en service. Trait pointillé : prévu, pas encore construit.

### 2. Les services sur le serveur

```mermaid
flowchart TB
  agent["Agent (navigateur)"]
  subgraph host["Un serveur Linux, Docker Compose"]
    subgraph stack["Conteneurs"]
      caddy["caddy<br/>proxy HTTPS, seul port public"]
      app["app<br/>pages web et tâches de fond"]
      postgres[("postgres<br/>aucun réseau")]
      render["render<br/>copie des images, aucun réseau"]
      subgraph oneshot["Lancés à la livraison, puis arrêtés"]
        migrate["migrate<br/>schéma de la base"]
        bootstrap["bootstrap<br/>première installation"]
      end
    end
    disk[/"Disque du serveur<br/>emails bruts, pièces jointes, sauvegardes"/]
    egress["Pare-feu de sortie<br/>courrier et DNS seulement"]
  end
  mailbox[("Boîte mail du support<br/>IMAP et SMTP")]

  agent -->|HTTPS| caddy
  caddy -->|HTTP interne| app
  app -->|socket Unix| postgres
  app <-->|dossier en mémoire| render
  migrate -.-> postgres
  bootstrap -.-> postgres
  app --> disk
  postgres -->|sauvegarde chaque nuit| disk
  app --> egress
  egress --> mailbox
```

- PostgreSQL et `render` n'ont aucun réseau : l'application joint la base par un socket Unix.
- L'application ne sort vers Internet que pour le courrier et le DNS ; un pare-feu sur l'hôte jette le reste.
- Tous les conteneurs sont en lecture seule, sans privilège, et tournent sur une image signée, désignée par son empreinte.

### 3. Ce qui tourne dans l'application

```mermaid
flowchart TB
  subgraph proc["Processus app"]
    web["Serveur web<br/>pages et sondes"]
    subgraph tasks["Neuf tâches de fond, surveillées et relancées"]
      direction LR
      subgraph watch["Échéances et contrôles"]
        direction TB
        reveil["reveil"]
        canari["canari"]
        empreinte_audit["empreinte_audit"]
      end
      subgraph outbound["Courrier envoyé"]
        direction TB
        envoi["envoi"]
        controle_envoyes["controle_envoyes"]
      end
      subgraph inbound["Courrier reçu"]
        direction TB
        releve["releve"]
        traitement["traitement"]
        copie_images["copie_images"]
        purge_pieces_jointes["purge_pieces_jointes"]
      end
    end
  end
  pg[("PostgreSQL")]
  box[("Boîte mail")]
  web --> pg
  tasks --> pg
  tasks --> box
```

| Tâche | Rôle |
|---|---|
| `releve` | lit la boîte mail et range chaque email tel que reçu |
| `traitement` | transforme chaque email rangé en message d'une demande |
| `copie_images` | fait recopier les images jointes par `render` |
| `purge_pieces_jointes` | supprime le contenu des pièces jointes après 90 jours |
| `envoi` | envoie les réponses en file |
| `controle_envoyes` | tranche les envois au résultat incertain en lisant le dossier « Envoyés » |
| `reveil` | rouvre les demandes reportées arrivées à échéance |
| `canari` | envoie un email témoin chaque heure et vérifie qu'il revient (désactivé par défaut) |
| `empreinte_audit` | envoie chaque jour hors du serveur l'empreinte du journal d'audit (désactivé par défaut) |

Une tâche qui meurt est relancée ; une tâche bloquée est signalée par une sonde interne.

## Limites connues

Ce qui sépare encore cet outil d'un service de production. Rien de ceci n'est caché dans le code :

| Limite | Conséquence | Prévu |
|---|---|---|
| Un seul serveur | une panne du serveur arrête le support jusqu'à sa remise en route | accepté à cette échelle |
| Sauvegardes sur le même serveur | la perte du serveur emporte la base et ses sauvegardes ; seuls les emails restent, dans la boîte mail | copie chiffrée hors serveur, avant la production |
| Aucune alerte automatique | la sonde des tâches de fond existe, mais personne n'est prévenu si elle passe au rouge | P2-T7 |
| Web et tâches de fond dans le même processus | un arrêt du processus coupe les deux à la fois ; il redémarre seul | accepté à cette échelle |
| Pas d'antivirus | les pièces jointes autres que les images ne sont pas analysées | P1-T7 |
| Pas de temps réel | l'écran d'un agent ne se met pas à jour seul quand un collègue agit | P1-T8c |
| Clôture automatique non branchée | la règle existe et est prouvée, aucune tâche ne l'applique encore | P2-T4 |
| Effacement d'un contact (RGPD) | les tables sont prêtes, la fonction n'existe pas | P2-T8b |
| Briques vides | les modules `kb`, `ai` et `sim` sont réservés mais vides | phases P4, P6, P2 |

## Sécurité, en bref

- Connexion par passkeys seulement ; sessions bornées (12 h d'inactivité, 7 jours au plus), protection CSRF, limites de débit.
- Chaque action sensible exige une preuve de droit que seule la couche d'autorisation peut créer (vérifié à la compilation).
- L'application ne peut pas modifier le schéma de la base, ni réécrire le journal d'audit.
- Image signée et analysée avant chaque livraison ; dépendances contrôlées (licences, alertes, ancienneté).
- La machine à états des demandes est prouvée formellement (Kani).

Modèle de menaces et règles : [`docs/SECURITY.md`](docs/SECURITY.md).

## Documentation

| Document | Contenu |
|---|---|
| [`docs/SCHEMAS.md`](docs/SCHEMAS.md) | tous les schémas de ce qui est construit, vérifiés par des tests |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | la cible, les principes, ce qui existe et ce qui est prévu |
| [`docs/DATA_MODEL.md`](docs/DATA_MODEL.md) | les tables en détail |
| [`docs/OPERATIONS.md`](docs/OPERATIONS.md) | installer, livrer, sauvegarder, surveiller |
| [`docs/DECISIONS.md`](docs/DECISIONS.md), [`docs/adr/`](docs/adr/) | pourquoi chaque choix a été fait |
| [`docs/PLAN.md`](docs/PLAN.md) | ce qui reste à faire, tâche par tâche |

## Développer

Il faut Rust stable, Docker (PostgreSQL 18 de développement) et [`just`](https://github.com/casey/just).

```sh
just db-up    # démarre la base de développement
just check    # tout ce que la CI vérifie : format, lints, tests sur un vrai PostgreSQL, dépendances
```

Les règles de contribution sont dans [`CLAUDE.md`](CLAUDE.md).

## Licence

[GNU Affero General Public License v3.0](LICENSE) (AGPL-3.0-only). Chacun peut utiliser, modifier et redistribuer ce
code ; qui le fait tourner comme service en ligne pour d'autres doit aussi leur donner le code source, modifications
comprises. Les améliorations restent ainsi ouvertes, au profit de toutes les associations.
