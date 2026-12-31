# Installer Waqf Support dans votre organisation

Guide court pour une première installation. Il suffit de savoir ouvrir une connexion SSH et copier des commandes. Le détail de chaque
étape, et tout ce qui vient après, est dans [`OPERATIONS.md`](OPERATIONS.md).

> **L'image de l'application est encore privée.** Le code est public, mais télécharger l'application prête à installer demande un accès,
> à demander au responsable du projet (« Accès à l'image », plus bas). L'outil n'est pas encore en production : à réserver à un essai.

![Installer en cinq étapes : la machine, le nom de domaine, install.sh, le premier compte, la boîte mail ; puis le détail de ce que fait install.sh](schemas/installation.svg)

## Ce qu'il faut

| Quoi | Détail |
|---|---|
| Une machine réservée à l'outil | Debian 13, processeur x86-64, 4 Go de mémoire (8 conseillés), 15 Go libres au moins. Un petit serveur loué (VPS) ou une machine virtuelle dans un cloud suffit. Vous avez déjà un cluster Kubernetes : [`KUBERNETES.md`](KUBERNETES.md). |
| Un compte personnel sur cette machine | avec `sudo` et une **clé SSH**. Pas `root` : le script va lui fermer la porte, ainsi qu'aux mots de passe. |
| Un nom de domaine | par exemple `support.mon-association.org`, dont l'enregistrement DNS mène à la machine. |
| Une boîte mail | avec IMAP (port 993) et SMTP (port 465 ou 587), de préférence un mot de passe d'application. |

## Louer la machine

Le montage est le même partout : une seule machine, un pare-feu devant, une adresse IP qui ne change pas. Ni base de données gérée,
ni répartiteur de charge, ni stockage objet : tout est dans la machine.

![Déploiement sur une machine virtuelle : pare-feu de l'hébergeur, pare-feu de la machine, quatre conteneurs, disque de la machine, boîte mail et registre d'images à l'extérieur](schemas/deploiement-vm.svg)

### Chez AWS (EC2)

> Écrit d'après la documentation d'AWS et de Debian et les contrôles de `install.sh` ; **pas encore essayé sur AWS**.

1. **Lancer une instance** (EC2, « Launch instance »), dans une région proche de vos utilisateurs :

   | Réglage | Valeur |
   |---|---|
   | Image (AMI) | [« Debian 13 »](https://aws.amazon.com/marketplace/pp/prodview-goqtn6wuqa2sc), éditeur Debian, 64-bit (x86). Pas la version Arm. |
   | Type | 4 Gio de mémoire au moins, processeur Intel ou AMD : `t3.medium` pour un essai, `t3.large` (8 Gio) pour être à l'aise. Pas `t4g` (Arm). |
   | Clé SSH | une paire de clés à vous ; gardez le fichier, il ne se retélécharge pas |
   | Disque | 30 Gio, type gp3, chiffré. La taille proposée d'office peut être trop petite : le script exige 15 Gio libres. |
   | Métadonnées | version 2 exigée (« V2 only ») ; aucun rôle IAM : l'outil n'appelle aucun service AWS |

2. **Régler le groupe de sécurité** (le pare-feu d'AWS). En entrée, trois règles ; en sortie, laisser la règle d'origine (tout permis) :
   la machine filtre elle-même ce que l'application envoie.

   | Port | Source | Pour quoi |
   |---|---|---|
   | TCP 22 | **votre adresse seulement** | SSH ; si votre adresse change, corrigez cette règle dans la console AWS |
   | TCP 80 | partout | obtenir et renouveler le certificat HTTPS |
   | TCP 443 | partout | l'application |

   Le port 25 n'est pas utilisé : l'envoi passe par votre fournisseur de courrier, en 465 ou 587.

3. **Fixer l'adresse IP** : créer une « Elastic IP » et l'associer à l'instance. Sans elle, l'adresse change à chaque arrêt et le nom
   de domaine ne mène plus nulle part. AWS facture toute adresse IPv4 publique.
4. **Créer l'enregistrement DNS** de type A : `support.mon-association.org` vers cette adresse, chez votre registraire ou dans Route 53.
5. **Se connecter**, puis passer à « Installer » ci-dessous. Le compte fourni, `admin`, a déjà `sudo` et votre clé : rien à créer.

   ```sh
   ssh -i ma-cle.pem admin@support.mon-association.org
   ```

Le script dira que le domaine mène à une adresse « qui n'est pas une adresse de cette machine » : c'est normal chez AWS, qui place
l'adresse publique devant l'instance. Une fois l'outil installé, programmez des instantanés du disque (Data Lifecycle Manager) : c'est une
copie hors de la machine, simple à mettre en place, à compléter par une copie chez un autre fournisseur.

### Chez un autre hébergeur

| Chez AWS | Ailleurs (OVHcloud, Hetzner, Scaleway, Azure…) |
|---|---|
| instance EC2 | VPS ou machine virtuelle, Debian 13, x86-64 |
| groupe de sécurité | pare-feu de l'hébergeur, mêmes trois ports ; s'il n'y en a pas, celui de la machine (posé par le script) suffit |
| Elastic IP | adresse IP fixe ou réservée ; souvent incluse avec un VPS |
| compte `admin` | `debian`, un compte choisi, ou seulement `root` (voir ci-dessous) |

Si votre hébergeur ne donne que `root`, déposez d'abord votre clé SSH chez lui (sinon la dernière ligne échoue), créez votre compte
(remplacez `amina`), puis reconnectez-vous avec :

```sh
apt update && apt install -y sudo && adduser amina && adduser amina sudo
install -d -m 700 -o amina -g amina /home/amina/.ssh
install -m 600 -o amina -g amina /root/.ssh/authorized_keys /home/amina/.ssh/authorized_keys
```

## Installer

```sh
sudo apt update && sudo apt install -y git
git clone https://github.com/salam-islam/waqf-support
# Choisit la dernière version numérotée, puis contrôle la machine sans rien changer
version=$(git -C waqf-support describe --tags --match 'v[0-9]*' --abbrev=0) &&
  git -C waqf-support -c advice.detachedHead=false checkout "$version" &&
  sudo bash waqf-support/deploy/install.sh --check
```

Si tout est bon :

```sh
sudo bash waqf-support/deploy/install.sh
```

Le script demande l'adresse web et l'email du premier propriétaire, dit ce qu'il va changer, et attend que vous écriviez « oui ».
**Gardez la fenêtre ouverte** et essayez une nouvelle connexion SSH dans une autre avant de la fermer.

À la fin, il affiche un lien valable 48 heures. Ouvrez-le pour créer votre clé d'accès (empreinte, visage ou clé de sécurité), et gardez
les codes de secours. Ce lien donne tous les droits : ne le collez ni dans un message ni dans un document.

### Accès à l'image

Tant que l'image est privée, le script s'arrête après avoir préparé le serveur et le dit. Le responsable du projet ouvre l'accès à votre
compte GitHub, vous créez un jeton limité à `read:packages` avec une date de fin, puis :

```sh
sudo -u deploy -H docker login ghcr.io             # nom GitHub, puis le jeton à la place du mot de passe
sudo bash waqf-support/deploy/install.sh           # reprend là où il s'était arrêté
```

## Première mise en route

À la première connexion, « Mise en route » guide le propriétaire en cinq étapes : nom, seul ou en équipe, langues, boîte mail et email d'essai,
formulaire. Chacune se passe et se reprend. Seule la boîte demande encore le serveur : c'est la partie suivante.

Une autre installation est déjà réglée comme vous le voulez : « Réglages », puis « Fichier des réglages », donne un fichier à reprendre
ici. Il ne contient aucun secret. Le site public, l'envoi, la boîte, l'IA et les protections du bot restent à régler à la main.

## Brancher la boîte mail

Un écran est prévu (P2-T38). En attendant, trois commandes sur le serveur.

1. Le mot de passe de la boîte, tapé sans s'afficher :

   ```sh
   sudo bash -c 'umask 077; read -rs p && printf %s "$p" > /srv/waqf/secrets/mailbox-support && chown root:waqf-secrets /srv/waqf/secrets/mailbox-support && chmod 0440 /srv/waqf/secrets/mailbox-support'
   ```

2. Les serveurs de la boîte (remplacez les adresses par les vôtres) :

   ```sh
   sudo -u deploy -H /srv/waqf/stack/waqf-compose exec -T postgres sh -c 'PGPASSWORD=$(cat /run/secrets/migrator_password) psql -v ON_ERROR_STOP=1 -h /run/waqf-pg -U migrator -d waqf' <<'SQL'
   INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
   VALUES ('support@mon-association.org', 'mon-association.org', 'imap.hebergeur.example', 993, 'smtp.hebergeur.example', 587, 'mailbox-support', true);
   SQL
   ```

3. Redémarrer l'application : `sudo -u deploy -H /srv/waqf/stack/waqf-compose restart app`

Écrivez à la boîte depuis une autre adresse : le message doit apparaître dans « Libres » en quelques minutes. **Les réponses ne partent pas
encore** : l'envoi s'allume ensuite, avec un essai, en suivant « Activer l'envoi des réponses » dans [`OPERATIONS.md`](OPERATIONS.md) §2.
Ouvrez aussi la boîte une fois chez votre hébergeur, pour vérifier les noms des dossiers « Envoyés » et « Indésirables ».

## Tous les jours : la commande `waqf`

| Commande | Ce qu'elle fait |
|---|---|
| `sudo waqf status` | Dit si tout va bien : site, tâches de fond, sauvegardes, place libre, version. Chaque problème est nommé avec quoi faire. |
| `sudo waqf update` | Passe à la dernière version. Montre d'abord ce qui change, puis attend « oui ». |
| `sudo waqf rollback` | Revient à la version d'avant, si elle marche encore sur la base. Les demandes et les réglages restent. |
| `sudo waqf backup` | Sauvegarde tout de suite, et copie hors du serveur si c'est réglé. |
| `sudo waqf restore` | Remet une sauvegarde : elle est vérifiée d'abord, et la base en service est gardée tant que la restaurée n'a pas démarré. |
| `sudo waqf resume` | Rallume l'envoi après une restauration, une fois les demandes relues. |
| `sudo waqf logs` | Montre les derniers messages de l'application. |

## Si quelque chose bloque

Relancer `install.sh` est sans danger : il reprend une installation interrompue et ne modifie jamais une application déjà en service.

| Message | Quoi faire |
|---|---|
| application installée, mais quelque chose ne va pas | `sudo waqf status` |
| « à corriger : … » | Rien n'a été changé. Corriger chaque point, puis relancer. |
| « image non lisible » | Accès manquant (voir plus haut), ou version pas encore publiée : attendre une heure et relancer. Vérifier que la commande « dernière version » (plus haut) a bien été lancée. |
| « signature absente ou invalide », « image non signée » | Ne pas contourner. Relancer plus tard ; si cela dure, prévenir le projet. |
| « tests de fumée en échec » | Le plus souvent, le domaine ne mène pas encore à la machine, donc pas de certificat HTTPS. Vérifier le DNS (et une ancienne adresse IPv6 oubliée), attendre, relancer. |
| « pas de lien » | Un compte existe déjà, ou un premier lien est encore valable. Lien perdu : [`OPERATIONS.md`](OPERATIONS.md) §2. |

## Ensuite

- **Le chemin d'une version**, du code au serveur, est dessiné dans [`SCHEMAS.md`](SCHEMAS.md) §11.
- **Sauvegardes** : une par nuit, sur la même machine. Copiez-les régulièrement ailleurs : si la machine est perdue, elles le sont aussi.
- **Réglages** : nom de l'organisation, politique de confidentialité, délais et signature se règlent dans l'application, menu « Réglages ».
- **Chiffres de l'équipe et bot public** : ils demandent en plus un réglage sur le serveur (secret `db_ro_password`, et `bot_source` pour le
  bot), voir [`OPERATIONS.md`](OPERATIONS.md) §2.
- **Mises à jour** : `sudo waqf update`. La commande trouve la dernière
  [version numérotée](https://github.com/salam-islam/waqf-support/releases), montre ce qui change et ce qu'il faut faire avant, puis attend
  « oui ». Elle sauvegarde d'abord ; si la nouvelle version ne démarre pas, l'ancienne est remise. `--check` montre sans rien changer. Le serveur cherche aussi
  chaque jour : « Réglages », « Mises à jour » choisit entre prévenir par email (au départ) et installer seul. La version en
  service se lit en bas de la page « Réglages ».
