# Installer Waqf Support dans votre organisation

Guide court pour une première installation. Il suffit de savoir ouvrir une connexion SSH et copier des commandes. Le détail de chaque
étape, et tout ce qui vient après, est dans [`OPERATIONS.md`](OPERATIONS.md).

> **L'image de l'application est encore privée.** Le code est public, mais télécharger l'application prête à installer demande un accès,
> à demander au responsable du projet (« Accès à l'image », plus bas). L'outil n'est pas encore en production : à réserver à un essai.

![Installer en cinq étapes : la machine, le nom de domaine, install.sh, le premier compte, la boîte mail ; puis le détail de ce que fait install.sh](schemas/installation.svg)

## Ce qu'il faut

| Quoi | Détail |
|---|---|
| Une machine réservée à l'outil | Debian 13, Ubuntu 24.04 ou Ubuntu 26.04, processeur x86-64, 4 Go de mémoire (8 conseillés, davantage avec une IA locale : [tailles](MISE_EN_PRODUCTION.md#quelle-taille-de-machine)), 15 Go libres au moins. Un petit serveur loué (VPS) ou une machine virtuelle dans un cloud suffit. Vous avez déjà un cluster Kubernetes : [`KUBERNETES.md`](KUBERNETES.md). |
| Un compte personnel sur cette machine | avec `sudo` et une **clé SSH**. Pas `root` : le script va lui fermer la porte, ainsi qu'aux mots de passe. |
| Un nom de domaine | par exemple `support.mon-association.org`, dont l'enregistrement DNS mène à la machine. |
| Une boîte mail | avec IMAP (port 993) et SMTP (port 465 ou 587), de préférence un mot de passe d'application. |

## Louer la machine

Le montage est le même partout : une seule machine, un pare-feu devant, une adresse IP qui ne change pas. Ni base de données gérée,
ni répartiteur de charge : tout est dans la machine, sauf la copie chiffrée des sauvegardes.

![Déploiement sur une machine virtuelle : pare-feu de l'hébergeur, pare-feu de la machine, quatre conteneurs, disque de la machine, boîte mail et registre d'images à l'extérieur](schemas/deploiement-vm.svg)

### Chez AWS (EC2)

> Écrit d'après la documentation d'AWS et de Debian et les contrôles de `install.sh` ; **pas encore essayé sur AWS**.

**En une fois, avec le modèle** [`deploy/aws/waqf.yaml`](../deploy/aws/waqf.yaml). Il crée la machine, son adresse fixe, son pare-feu, et un
espace S3 verrouillé où elle dépose chaque nuit une copie chiffrée, sans aucune clé à garder. Tout reste dans votre compte, à vos frais.

1. Dans la région choisie, créez une paire de clés SSH (EC2, « Key pairs ») et notez le numéro (`ami-…`) de l'image
   [« Debian 13 »](https://aws.amazon.com/marketplace/pp/prodview-goqtn6wuqa2sc) 64-bit (x86), éditeur Debian.
2. CloudFormation, « Create stack », « Upload a template file » : donnez ce fichier, puis répondez aux questions (adresse web, clé, votre
   adresse IP suivie de `/32`, image). Cochez l'accord demandé pour le rôle IAM : il permet seulement de déposer des copies.
3. L'onglet « Outputs » donne l'enregistrement DNS à créer (déjà fait si vous avez donné une zone Route 53), la commande de connexion et
   l'adresse de l'espace. Passez à « Installer » ci-dessous, puis réglez la copie avec `sudo waqf offsite`.

Trois précautions :

- **Ne changez plus l'image, la clé ni la taille du disque dans la pile ensuite** : AWS remplacerait la machine par une machine vide. Pour
  agrandir le disque : EC2, « Volumes », « Modify volume », puis redémarrez la machine, qui prend la place toute seule.
- Une copie déposée ne peut pas être effacée avant 30 jours, même par vous.
- Supprimer la pile n'arrête rien et ne supprime rien : machine, adresse, réseau et copies restent, et restent payants. Pour tout arrêter, il
  faut les supprimer un par un dans la console.

**À la main**, si vous préférez :

1. **Lancer une instance** (EC2, « Launch instance »), dans une région proche de vos utilisateurs :

   | Réglage | Valeur |
   |---|---|
   | Image (AMI) | [« Debian 13 »](https://aws.amazon.com/marketplace/pp/prodview-goqtn6wuqa2sc), éditeur Debian, 64-bit (x86). Pas la version Arm. |
   | Type | 4 Gio de mémoire au moins, processeur Intel ou AMD : `t3.medium` pour un essai, `t3.large` (8 Gio) pour être à l'aise. Pas `t4g` (Arm). |
   | Clé SSH | une paire de clés à vous ; gardez le fichier, il ne se retélécharge pas |
   | Disque | 30 Gio, type gp3, chiffré. La taille proposée d'office peut être trop petite : le script exige 15 Gio libres. |
   | Métadonnées | version 2 exigée (« V2 only ») ; un rôle IAM seulement pour copier les sauvegardes dans S3 sans clé ([`OPERATIONS.md`](OPERATIONS.md) §3) |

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
| instance EC2 | VPS ou machine virtuelle, Debian 13 ou Ubuntu (24.04, 26.04), x86-64 |
| groupe de sécurité | pare-feu de l'hébergeur, mêmes trois ports ; s'il n'y en a pas, celui de la machine (posé par le script) suffit |
| Elastic IP | adresse IP fixe ou réservée ; souvent incluse avec un VPS |
| compte `admin` | `debian`, `ubuntu`, un compte choisi, ou seulement `root` (voir ci-dessous) |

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

Faites tout de suite une première sauvegarde : `sudo waqf backup`. Sans elle, `sudo waqf status` signale jusqu'à la nuit qu'il n'y en a aucune.

### Accès à l'image

Tant que l'image est privée, le script s'arrête après avoir préparé le serveur et le dit. Le responsable du projet ouvre l'accès à votre
compte GitHub (demandez-le à la personne qui vous a présenté l'outil, ou par une « issue » du dépôt, sans y mettre de jeton), vous créez un jeton limité à `read:packages` avec une date de fin, puis :

```sh
sudo -u deploy -H docker login ghcr.io             # nom GitHub, puis le jeton à la place du mot de passe
sudo bash waqf-support/deploy/install.sh           # reprend là où il s'était arrêté
```

### Depuis votre propre copie

Facultatif : vous publiez et signez vous-même l'image, et ne dépendez plus de notre dépôt. **À choisir avant d'installer**, avec la version
0.10.0 ou une plus récente.

1. Créez sur GitHub un dépôt **vide et public** (pas un « fork », qui arrive avec nos étiquettes et sa publication éteinte).
2. Envoyez-y la version voulue, depuis votre ordinateur (remplacez `Mon-Asso/support`) :

   ```sh
   git clone https://github.com/salam-islam/waqf-support && cd waqf-support
   git remote add copie git@github.com:Mon-Asso/support.git
   git push copie "$(git describe --tags --match 'v[0-9]*' --abbrev=0)^{commit}:refs/heads/main"
   ```

   Votre dépôt la contrôle, publie l'image signée et sa page de version en une heure environ.
3. Dans la page du paquet créé sur GitHub, rendez l'image publique, ou suivez « Accès à l'image » avec votre propre jeton.
4. Installez comme plus haut, en clonant **votre** adresse, écrite avec les mêmes majuscules que sur GitHub. Le script dit d'où viennent
   l'application et ses mises à jour avant de demander « oui », et le note dans `/etc/waqf/source` ; `sudo waqf status` le rappelle.

Pour chaque nouvelle version : `git pull`, puis la même commande `git push`. `sudo waqf update` la trouve ensuite sur votre dépôt. Envoyez
les versions une par une : une page n'est créée que pour la dernière reçue. Une application déjà installée depuis notre dépôt ne change
pas de source sur place : installez une machine neuve depuis votre copie, puis `sudo waqf restore`.

### Derrière un répartiteur de charge

L'outil n'en a pas besoin : une seule machine répond. S'il est imposé chez vous :

- **Répartiteur réseau** (Network Load Balancer chez AWS), le plus simple : il transmet les ports 80 et 443 sans ouvrir la connexion et garde l'adresse
  du visiteur (réglage de départ chez AWS si la cible est une instance). Rien à régler sur le serveur.
- **Répartiteur web** (Application Load Balancer) : port 80 vers le port 80 en HTTP (le certificat du serveur en dépend), port 443 vers le port
  443 en HTTPS. Choisissez une règle de sécurité **TLS 1.3** : avec une autre, AWS joint le serveur en TLS 1.2, qu'il refuse. Puis déclarez les
  sous-réseaux du répartiteur, et eux seuls (ici un exemple) :

  ```sh
  echo 'WAQF_TRUSTED_PROXIES="10.0.1.0/24 10.0.2.0/24"' | sudo tee -a /srv/waqf/stack/waqf.env
  sudo -u deploy -H /srv/waqf/stack/waqf-compose up --detach caddy && sudo waqf status
  ```

  Sans cette ligne, tous les visiteurs ont la même adresse aux yeux de l'outil, et ses limites les bloquent ensemble. Toute machine de ces
  sous-réseaux peut se faire passer pour un visiteur : fermez aussi les ports 80 et 443 du serveur à tout le reste.

## Première mise en route

À la première connexion, « Mise en route » guide le propriétaire en cinq étapes : nom, seul ou en équipe, langues, boîte mail et email d'essai,
formulaire. Chacune se passe et se reprend. Seul le mot de passe de la boîte se tape sur le serveur : c'est la partie suivante.

Une autre installation est déjà réglée comme vous le voulez : « Réglages », puis « Fichier des réglages », donne un fichier à reprendre
ici. Il ne contient aucun secret. Le site public, l'envoi, la boîte, l'IA et les protections du bot restent à régler à la main.

## Brancher la boîte mail

1. Dans l'application : « Réglages », « Boîtes mail », « Ajouter une boîte ». Recopiez les serveurs donnés par votre hébergeur, gardez
   `mailbox-support`, le nom proposé pour le mot de passe, ne cochez pas encore « En service », puis « Voir l'effet avant de confirmer »,
   « Confirmer avec ma passkey » et « Enregistrer ». Relisez les serveurs : ce nom leur est lié pour toujours. Après une faute de frappe, prenez un autre nom (`mailbox-support2`).
2. Sur le serveur, le mot de passe, tapé sans s'afficher (la page montre la commande exacte) :

   ```sh
   sudo bash /srv/waqf/stack/mailbox-secret.sh mailbox-support
   ```

3. Dans l'application : « Tester » dit si la connexion, le mot de passe et les dossiers sont bons. Puis « Modifier », cochez
   « En service », confirmez. Rien à redémarrer. Les emails déjà dans la boîte deviennent aussi des
   demandes.

Écrivez à la boîte depuis une autre adresse : le message doit apparaître dans « Libres » en quelques minutes. **Les réponses ne partent pas
encore** : l'envoi s'allume ensuite, avec un essai, en suivant « Activer l'envoi des réponses » dans [`OPERATIONS.md`](OPERATIONS.md) §2.
Ouvrez aussi la boîte une fois chez votre hébergeur, pour vérifier les noms des dossiers « Envoyés » et « Indésirables ».

## Tous les jours : la commande `waqf`

| Commande | Ce qu'elle fait |
|---|---|
| `sudo waqf status` | Dit si tout va bien : site, tâches de fond, sauvegardes, place libre, version. Chaque problème est nommé avec quoi faire. |
| `sudo waqf update` | Passe à la dernière version. Montre d'abord ce qui change, puis attend « oui ». |
| `sudo waqf rollback` | Revient à la version d'avant. Les demandes et les réglages restent, sauf si elle ne marche plus sur la base : elle revient alors avec la sauvegarde faite juste avant la mise à jour, et la commande le dit avant de commencer. |
| `sudo waqf backup` | Sauvegarde tout de suite, et copie hors du serveur si c'est réglé. |
| `sudo waqf offsite` | Règle la copie chiffrée chez un autre fournisseur, ou dans votre compte AWS : questions, essai, première copie. |
| `sudo waqf watch` | Règle l'alerte : une autre machine vous prévient si celle-ci tombe ou va mal. Questions, essai, fausse alerte. |
| `sudo waqf restore` | Remet une sauvegarde : elle est vérifiée d'abord, et la base en service est gardée tant que la restaurée n'a pas démarré. Avec `--exercise` : pour s'entraîner sur une machine neuve, boîtes mail hors service. |
| `sudo waqf resume` | Rallume l'envoi après une restauration, une fois les demandes relues. |
| `sudo waqf domain <adresse>` | Change l'adresse web, par exemple d'un nom d'essai au vrai. Créez d'abord l'enregistrement DNS du nouveau nom. Les clés d'accès sont à refaire ; la commande dit ce qui cesse de marcher avant de demander « oui ». Connexion coupée pendant ce temps : relancer la même commande, elle finit et donne le lien. |
| `sudo waqf logs` | Montre les derniers messages de l'application. |

Vous essayez l'outil sous un nom provisoire ? Prenez dès le début le nom définitif si vous le connaissez : avec une autre adresse, chacun doit
refaire sa clé d'accès, et le formulaire posé sur votre site est à remplacer.

## Si quelque chose bloque

Relancer `install.sh` est sans danger : il reprend une installation interrompue et ne modifie jamais une application déjà en service.

| Message | Quoi faire |
|---|---|
| application installée, mais quelque chose ne va pas | `sudo waqf status` |
| « à corriger : … » | Rien n'a été changé. Corriger chaque point, puis relancer. |
| « image non lisible » | Accès manquant (voir plus haut), ou version pas encore publiée : attendre une heure et relancer. Vérifier que la commande « dernière version » (plus haut) a bien été lancée. |
| « signature absente ou invalide », « image non signée » | Ne pas contourner. Depuis votre copie : cloner l'adresse avec les mêmes majuscules que sur GitHub. Relancer plus tard ; si cela dure, prévenir le projet. |
| « tests de fumée en échec » | Le plus souvent, le domaine ne mène pas encore à la machine, donc pas de certificat HTTPS. Vérifier le DNS (et une ancienne adresse IPv6 oubliée), attendre, relancer. |
| « pas de lien » | Un compte existe déjà, ou un premier lien est encore valable. Lien perdu : [`OPERATIONS.md`](OPERATIONS.md) §2. |

## Ensuite

- **Avant de recevoir de vrais messages** : la liste à suivre dans l'ordre, avec qui fait quoi et la preuve à garder, est dans [`MISE_EN_PRODUCTION.md`](MISE_EN_PRODUCTION.md).
- **Le chemin d'une version**, du code au serveur, est dessiné dans [`SCHEMAS.md`](SCHEMAS.md) §11.
- **Sauvegardes** : une par nuit, sur la même machine : si elle est perdue, elles le sont aussi. `sudo waqf offsite` les copie chaque nuit,
  chiffrées, dans votre propre stockage ([`OPERATIONS.md`](OPERATIONS.md) §3, « Mise en route »).
- **Réglages** : nom de l'organisation, politique de confidentialité, délais et signature se règlent dans l'application, menu « Réglages ».
- **Chiffres de l'équipe** : ils marchent dès l'installation, menu « Chiffres ». **Bot public** : il se montre dans « Réglages »,
  « Site public ». Voir [`OPERATIONS.md`](OPERATIONS.md) §2.
  **Ne montrez pas encore un vrai bot au public** : une protection de la base reste à livrer (P5-T3c4).
- **Mises à jour** : `sudo waqf update`. La commande trouve la dernière
  [version numérotée](https://github.com/salam-islam/waqf-support/releases), montre ce qui change et ce qu'il faut faire avant, puis attend
  « oui ». Elle sauvegarde d'abord ; si la nouvelle version ne démarre pas, l'ancienne est remise. `--check` montre sans rien changer. Le serveur cherche aussi
  chaque jour : « Réglages », « Mises à jour » choisit entre prévenir par email (au départ) et installer seul. La version en
  service se lit en bas de la page « Réglages ».
