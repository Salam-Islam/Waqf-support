# Waqf Support

Outil de support par email pour une association à but non lucratif (un Waqf) : une boîte partagée où des bénévoles
répondent aux mosquées et aux fidèles, en français, en arabe (droite à gauche) et en anglais. Code ouvert, auto-hébergé,
pensé pour être repris par d'autres associations.

**État** : en construction. Une pile de recette (staging) tourne ; il n'y a pas encore de production.
Pourquoi ce projet existe : [`docs/VISION.md`](docs/VISION.md). Ce qui reste à faire : [`docs/PLAN.md`](docs/PLAN.md).

## Architecture en bref

| Brique | Ce que c'est |
|---|---|
| Proxy | Caddy, seul point d'entrée public (HTTPS) |
| Application | un seul binaire Rust, `app` : les pages web **et** les tâches de fond |
| Base de données | PostgreSQL 18, sans réseau, jointe par un socket Unix |
| Copie des images | `render`, même image, conteneur sans réseau ni secret |
| Fichiers | brut des emails et pièces jointes, sur le disque du serveur |
| Extérieur | la boîte mail du support (IMAP et SMTP), rien d'autre |

Il n'y a **ni Redis, ni file de messages, ni moteur de recherche, ni microservice** : la file d'envoi est une table
PostgreSQL (`outbox`), le registre des emails reçus en est une autre, et les fichiers sont sur disque.

Les schémas ci-dessous décrivent ce qui existe dans le code, pas la cible. Ils sont recopiés de
[`docs/SCHEMAS.md`](docs/SCHEMAS.md), qui contient aussi les autres (réception d'un email, réponse d'un agent, machine à états,
modèle de données, rôles SQL, livraison) ; un test (`crates/testkit/tests/schemas.rs`) refuse que cette page et
`docs/SCHEMAS.md` divergent.

### Qui parle à quoi

```mermaid
flowchart LR
  contact["Fidèle ou mosquée<br/>(écrit un email)"]
  agent["Agent bénévole ou admin<br/>(navigateur, passkey)"]
  owner["Propriétaire du serveur<br/>(SSH, livraison)"]
  mailbox[("Boîte mail du support<br/>chez un fournisseur IMAP + SMTP")]
  ws["Waqf Support<br/>(un serveur, un binaire, une base)"]
  ghcr[("Registre d'images<br/>GHCR + journal Sigstore")]
  widget["Widget et centre d'aide"]
  llm["Modèle de langue (API)"]

  contact -->|email| mailbox
  mailbox -->|réponse par email| contact
  ws -->|"relève : IMAP sur TLS, port 993"| mailbox
  ws -->|"envoi : SMTP chiffré, port 465 ou 587"| mailbox
  agent -->|"HTTPS, TLS 1.3"| ws
  owner -->|"deploy.sh : image signée, par digest"| ws
  ghcr -->|"image vérifiée par cosign"| ws
  widget -.->|prévu| ws
  ws -.->|"prévu : contenu masqué"| llm
```

Trait plein : en service. Trait pointillé : prévu, pas encore construit.

### Les services sur le serveur

```mermaid
flowchart TB
  browser["Navigateur de l'agent"]
  provider[("Fournisseur de la boîte mail")]

  subgraph host["Serveur (Debian, Docker Compose)"]
    egress["waqf-egress : filtre de l'hôte<br/>TCP 465, 587, 993 et DNS ; le reste est jeté"]
    secrets[/"Dossier des secrets<br/>root:waqf-secrets, 0440"/]
    blobs[/"Dossier blobs<br/>brut des emails et pièces jointes, 0700"/]
    backups[/"Sauvegardes : pg_dump chaque nuit et avant chaque migration,<br/>contrôle d'ancienneté (36 h) chaque jour,<br/>essai de restauration chaque semaine"/]

    subgraph stack["Pile waqf-staging : conteneurs en lecture seule, sans capacité"]
      caddy["caddy<br/>ports 80 et 443, TLS 1.3, en-têtes de sécurité"]
      app["app<br/>web + tâches de fond, utilisateur 65532"]
      render["render<br/>copie des images, aucun réseau, aucun secret"]
      postgres[("postgres 18<br/>aucun réseau, aucun port TCP")]
      migrate["migrate<br/>ponctuel, rôle migrator"]
      bootstrap["bootstrap<br/>ponctuel, premier déploiement"]
      pgsocket[/"pgsocket : socket Unix en mémoire, 0770"/]
      exchange[/"render_exchange : dossier en mémoire, 0700"/]
    end
  end

  browser -->|"HTTPS (réseau edge)"| caddy
  caddy -->|"HTTP app:8080 (réseau internal, sans sortie)<br/>/readyz et /tasksz refusés, X-Waqf-Client-Ip écrasé"| app
  app --- pgsocket
  migrate --- pgsocket
  bootstrap --- pgsocket
  pgsocket -->|"scram-sha-256"| postgres
  app ---|"dépose .req, lit .png ou .err"| exchange
  render --- exchange
  app -->|"réseau mail"| egress
  egress -->|"IMAP 993, SMTP 465 ou 587"| provider
  secrets -.->|"montés fichier par fichier"| app
  secrets -.-> postgres
  app --- blobs
  postgres -.->|"docker exec pg_dump"| backups
```

Un seul point d'entrée, Caddy. PostgreSQL et `render` n'ont aucun réseau. L'application ne sort vers Internet que pour
le courrier (ports 465, 587 et 993) et le DNS.

### Ce qui tourne dans l'application

```mermaid
flowchart TB
  subgraph proc["Processus app (un seul conteneur)"]
    web["web<br/>pages htmx, sondes /healthz, /readyz, /tasksz"]
    health["jobs::health<br/>battements et verdicts, en mémoire"]
    subgraph tasks["Neuf boucles de fond, sous jobs::supervise"]
      subgraph inbound["Courrier reçu"]
        releve["releve<br/>IMAP vers registre et blobs"]
        traitement["traitement<br/>registre vers demandes"]
        copie_images["copie_images<br/>échange avec render"]
        purge_pieces_jointes["purge_pieces_jointes<br/>contenu supprimé après 90 jours"]
      end
      subgraph outbound["Courrier envoyé"]
        envoi["envoi<br/>outbox vers SMTP, toutes les 5 s"]
        controle_envoyes["controle_envoyes<br/>résultat inconnu : dossier Envoyés"]
      end
      subgraph watch["Échéances et contrôles"]
        reveil["reveil<br/>demandes reportées, chaque minute"]
        canari["canari<br/>une sonde par heure et par boîte"]
        empreinte_audit["empreinte_audit<br/>une fois par jour"]
      end
    end
  end
  pg[("PostgreSQL")]
  box[("Boîte mail (IMAP, SMTP)")]

  tasks -->|"un battement à chaque mise en attente"| health
  health -->|"lu par /tasksz, réseau interne seulement"| web
  web --> pg
  tasks --> pg
  inbound -->|"relève"| box
  outbound -->|"envoi"| box
  watch -->|"sonde et empreinte"| box
```

Le conteneur `app` est un seul processus : le serveur web et neuf tâches de fond, chacune surveillée et relancée si
elle meurt. Détail de chaque tâche : [`docs/SCHEMAS.md`](docs/SCHEMAS.md) §4.

## Documentation

| Document | Contenu |
|---|---|
| [`docs/SCHEMAS.md`](docs/SCHEMAS.md) | tous les schémas de ce qui est construit |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | la cible, les principes, ce qui existe et ce qui est prévu |
| [`docs/DATA_MODEL.md`](docs/DATA_MODEL.md) | les tables en détail |
| [`docs/SECURITY.md`](docs/SECURITY.md) | modèle de menaces et règles de sécurité |
| [`docs/OPERATIONS.md`](docs/OPERATIONS.md) | installer, livrer, sauvegarder, surveiller |
| [`docs/DECISIONS.md`](docs/DECISIONS.md) et [`docs/adr/`](docs/adr/) | pourquoi chaque choix a été fait |

## Développer

Rust stable, PostgreSQL 18 (Docker) et [`just`](https://github.com/casey/just). `just db-up` démarre la base de
développement, `just check` lance tout ce que la CI vérifie (format, lints, tests sur un vrai PostgreSQL, licences et
alertes de sécurité des dépendances). Les règles du dépôt sont dans [`CLAUDE.md`](CLAUDE.md).
