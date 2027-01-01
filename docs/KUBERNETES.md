# Installer dans un cluster Kubernetes (Helm)

Pour une organisation qui a **déjà** un cluster et quelqu'un pour l'entretenir. Sinon, une simple machine ([`INSTALLER.md`](INSTALLER.md))
est plus simple et tout aussi solide : l'outil tourne en un seul exemplaire, un cluster n'y ajoute aucune haute disponibilité.

> Essayé dans un cluster k3s 1.34 d'un seul nœud : installation, mise à jour, version cassée, retour arrière, restauration, copie hors du cluster (vers un serveur S3 de test), et sa remise en service dans un second cluster, vide. **Pas encore essayé** sur
> AWS (EKS), Azure (AKS) ou Google (GKE), ni avec une vraie boîte mail, ni derrière une vraie entrée HTTPS.

## Ce que le chart installe

Un pod, avec le même contenu que la machine unique : l'application, PostgreSQL, Caddy, la sauvegarde et l'aperçu des images. La base se
joint par un fichier du pod, jamais par le réseau. Trois disques : base, fichiers des emails, sauvegardes. Le certificat HTTPS est tenu
par l'entrée du cluster (Ingress). Une fois par jour, un second pod, très court, cherche s'il y a une version plus récente.

| Il faut | Détail |
|---|---|
| Kubernetes 1.29 au moins | des machines x86-64 (l'image n'existe pas pour Arm) |
| Des disques durables | une `StorageClass` par défaut, ou nommée dans les réglages ; disque de type bloc (EBS, Azure Disk), pas un partage de fichiers (EFS, NFS) |
| Une entrée HTTPS | un contrôleur Ingress et un certificat pour le domaine |
| Un réseau qui applique les `NetworkPolicy` | sinon l'application peut sortir vers tout Internet (contrôle plus bas) |
| Sur votre poste | `git`, `kubectl`, `helm` 3 ou 4, `openssl`, `cosign` |

## Installer

> La version 0.9.0 n'a pas ce chart : tant que c'est la dernière version numérotée, l'installation dans un cluster attend la suivante.

1. **Récupérer la dernière version** et lire l'empreinte de son image sur sa
   [page](https://github.com/salam-islam/waqf-support/releases) (« Image signée », `sha256:…`) :

   ```sh
   git clone https://github.com/salam-islam/waqf-support && cd waqf-support
   git checkout "$(git describe --tags --match 'v[0-9]*' --abbrev=0)"
   DIGEST=sha256:…
   ```

2. **Vérifier la signature.** Si cette commande échoue, ne pas continuer :

   ```sh
   cosign verify "ghcr.io/salam-islam/waqf-support@$DIGEST" \
     --certificate-identity https://github.com/Salam-Islam/Waqf-support/.github/workflows/ci.yml@refs/heads/main \
     --certificate-oidc-issuer https://token.actions.githubusercontent.com >/dev/null && echo "signature bonne"
   ```

3. **Créer l'espace de noms et les secrets.** Le script tire les mots de passe au hasard, sans les afficher, et refuse de les refaire :

   ```sh
   kubectl create namespace support
   kubectl label namespace support pod-security.kubernetes.io/enforce=restricted
   bash deploy/helm/create-secrets.sh support
   ```

   Gardez-en une copie dans votre coffre de mots de passe (`kubectl -n support get secret waqf-secrets -o yaml`), et plus tard une de
   `waqf-secrets-mailboxes`, où vont les mots de passe des boîtes. Tant que l'image est
   privée, ajoutez l'accès : `kubectl -n support create secret docker-registry waqf-registry --docker-server=ghcr.io
   --docker-username=… --docker-password=…`, et `pullSecrets` ci-dessous.

4. **Écrire vos réglages** dans un fichier à vous, `mes-reglages.yaml` (tous les réglages : [`values.yaml`](../deploy/helm/waqf/values.yaml)) :

   ```yaml
   domain: support.mon-association.org
   image:
     pullSecrets: [{ name: waqf-registry }] # seulement tant que l'image est privée
   ingress:
     className: traefik
     tlsSecret: support-tls # le certificat, par exemple créé par cert-manager
   networkPolicy:
     from: # n'admettre que l'entrée du cluster : ici, l'espace de noms de Traefik
       - namespaceSelector: { matchLabels: { kubernetes.io/metadata.name: traefik } }
   ```

5. **Installer**, puis suivre ce que la commande affiche (attendre, demander le lien du premier compte) :

   ```sh
   helm upgrade --install waqf deploy/helm/waqf -n support -f mes-reglages.yaml --set image.digest="$DIGEST" --wait --timeout 15m
   ```

Installée sous un autre nom que `waqf`, l'application donne ce nom au pod (`<nom>-0`) dans les commandes de cette page.

### L'entrée HTTPS, chez AWS (EKS)

Écrit d'après la documentation d'AWS, **pas encore essayé**. Avec le contrôleur « AWS Load Balancer » et un certificat ACM :

```yaml
ingress:
  className: alb
  annotations:
    alb.ingress.kubernetes.io/scheme: internet-facing
    alb.ingress.kubernetes.io/target-type: ip
    alb.ingress.kubernetes.io/listen-ports: '[{"HTTP": 80}, {"HTTPS": 443}]'
    alb.ingress.kubernetes.io/ssl-redirect: "443"
    alb.ingress.kubernetes.io/ssl-policy: ELBSecurityPolicy-TLS13-1-3-2021-06
    alb.ingress.kubernetes.io/certificate-arn: arn:aws:acm:…
    alb.ingress.kubernetes.io/healthcheck-path: /healthz
```

EKS demande aussi, de votre côté, le pilote de disques EBS avec une `StorageClass`, et les `NetworkPolicy` allumées dans le module réseau (VPC CNI).

### À régler sur toute entrée

- **TLS 1.3 seulement** si possible, et le port 80 redirigé vers 443 : sur une machine, Caddy l'impose ; ici, c'est l'entrée qui décide.
- **Fichiers joints** : accepter des envois de 11 Mio au moins.
- **Adresse du visiteur** : l'entrée doit écrire `X-Forwarded-For`. Elle sert à limiter les essais de connexion. Par défaut, seules les
  adresses privées sont crues comme proxys ; si votre entrée a une autre adresse, mettez-la dans `trustedProxies`, sinon tous les
  visiteurs comptent pour un seul et peuvent se bloquer entre eux. Le mieux est d'y mettre les seules adresses de l'entrée.
- **Qui peut joindre le pod** : sans `networkPolicy.from`, tout autre pod du cluster peut se faire passer pour n'importe quel visiteur et
  contourner cette limite. N'admettez que l'entrée du cluster : son espace de noms, ou les sous-réseaux de l'équilibreur chez AWS
  (`from: [{ ipBlock: { cidr: 10.0.0.0/20 } }]`).

## Contrôler la limite de sortie

Cette commande doit écrire « bloqué ». « OUVERT » : votre réseau n'applique pas les règles, à corriger avant d'ouvrir le service. Une
erreur, ou rien : le contrôle n'a pas eu lieu.

```sh
kubectl -n support exec waqf-0 -c backup -- bash -c 'getent hosts github.com >/dev/null || { echo "DNS en panne"; exit 1; }
  if timeout 5 bash -c "</dev/tcp/github.com/443" 2>/dev/null; then echo OUVERT; else echo bloqué; fi'
```

## Brancher une boîte mail

Autant de boîtes que vous voulez, sans redémarrer :

1. À l'écran, avec un compte propriétaire : « Boîtes mail », « Ajouter une boîte ». Donner à son mot de passe un nom, par exemple
   `mailbox-support`.
2. La page montre alors la commande à lancer sur votre poste, depuis le dossier de l'outil. Elle demande le mot de passe deux fois, sans l'afficher :

   ```sh
   bash deploy/helm/create-secrets.sh support --mailbox mailbox-support
   ```

3. Attendre deux minutes environ, puis « Tester » à l'écran, et mettre la boîte en service.

La même commande remplace un mot de passe. Changer d'hébergeur, ou envoyer par un autre fournisseur, demande un **nouveau** nom : l'ancien
continue de servir jusqu'à la fin du changement. Ces mots de passe sont dans un Secret à part, `waqf-secrets-mailboxes` : gardez-en aussi une copie dans votre coffre.
La suite (envoi, dossiers) est la même que sur une machine : [`INSTALLER.md`](INSTALLER.md).

## Joindre un service d'IA extérieur

Éteint d'office, et rien n'en a besoin. Pour enregistrer un service (OpenAI, Mistral…) et le tester à l'écran, il faut un relais : un petit
pod à part, sans secret, qui n'ouvre un passage que vers une liste fermée de noms. L'application, elle, ne sort toujours pas vers Internet.

```yaml
aiRelay:
  enabled: true
  hosts: [api.mon-service.org] # seulement pour un service absent de la liste de l'écran
```

Puis relancer la commande `helm upgrade` de l'installation, et « Tester » à la page « Intelligence artificielle ». Cette option n'a pas encore
été essayée dans un vrai cluster. Le cluster doit donner à ses services des adresses privées ordinaires (10.x, 172.16 à 172.31, 192.168.x), sinon
l'application refuse le relais. Avec `networkPolicy.enabled: false`, tout pod du cluster peut passer par le relais vers les noms de la liste. Avant de revenir à une version qui n'a pas cette option : `enabled: false`.

## Mettre à jour, revenir en arrière

Lire « À faire avant » sur la page de la version, se placer sur elle (`git fetch --tags && git checkout v…`), vérifier sa signature, puis
relancer la commande `helm upgrade` de l'installation avec la nouvelle empreinte. La base est sauvegardée d'abord ; sans sauvegarde
réussie, rien n'est migré. Le site est coupé le temps du redémarrage : moins de 20 secondes à l'essai, jusqu'à 5 minutes si un email est en
train de partir.

Si la commande échoue ou si la version déplaît :

```sh
helm -n support rollback waqf
```

L'application précédente revient avec les données d'aujourd'hui. **Seulement si la page de la version dit « Retour arrière : possible »** :
sinon, l'ancienne application tournerait sur une base qu'elle ne comprend pas. Dans ce cas, prenez un instantané des disques avant la
mise à jour : c'est lui qui permet de revenir. Même règle pour `--rollback-on-failure` (Helm 4) ou `--atomic` (Helm 3), qui font ce retour seuls.

**Installé depuis `main` avant janvier 2027** : le mot de passe de la boîte a changé de Secret. Le poser **avant** `helm upgrade`, sinon
l'application ne redémarre pas : `create-secrets.sh support --mailbox mailbox-support` (et `mailbox-send` s'il existe). Retirer `mailboxSendSecret` de vos réglages.

### Être prévenu d'une nouvelle version

Chaque jour, le pod `waqf-updates` lit la liste des versions publiées ; chaque propriétaire reçoit un email quand il y en a une plus récente,
et la page « Mises à jour » dit si elle corrige une faille. **Rien ne s'installe seul dans un cluster** : c'est toujours la commande
`helm upgrade` ci-dessus. Pour vérifier tout de suite, après l'installation par exemple (la page suit en dix minutes) :

```sh
kubectl -n support delete job premiere-verification --ignore-not-found
kubectl -n support create job --from=cronjob/waqf-updates premiere-verification
kubectl -n support wait --for=condition=Ready pod -l job-name=premiere-verification --timeout=3m
kubectl -n support logs -f job/premiere-verification
```

Ce pod sort vers le Web (port 443, `raw.githubusercontent.com`), mais ne voit ni la base, ni un secret, ni un email. Il n'envoie rien. Il tourne sur la
même machine que l'application, dont il partage un disque. Votre copie de l'image est sur un autre registre que `ghcr.io` : dire quel dépôt publie les
versions, `updates: { source: organisation/dépôt }`. Pour l'éteindre, `updates: { check: false }` : plus personne n'est prévenu, même d'une faille corrigée.
La page le montre quand la dernière vérification date de plus de deux jours. Mêmes limites que la copie hors du cluster pour un disque partagé
entre deux pods : pas de `ReadWriteOncePod`, et SELinux (Bottlerocket, RHEL) pas essayé.

**Agrandir un disque** se fait à part d'une mise à jour : un disque ne rétrécit pas, donc `helm rollback` vers une révision où il était plus
petit est refusé. Pour revenir quand même, relancez `helm upgrade` avec l'ancienne empreinte et la nouvelle taille, après
vous être replacé sur l'étiquette de cette ancienne version (`git checkout v…`) : le chart et l'image vont ensemble.

**« base vide alors que des sauvegardes existent »** dans le journal de `backup-before-change` : l'application refuse de démarrer, car la vraie
base n'est pas sur le disque monté. Vérifiez `persistence.database` avant tout ; `acceptEmptyDatabase: true` repart de zéro, exprès.

## Sauvegardes

Une par jour dans le disque `backups` (14 gardées), plus une avant chaque changement de version et une avant chaque restauration (5 de
chaque) ; l'âge annoncé dans la politique de confidentialité est respecté. Un échec s'écrit dans le journal du conteneur `backup` et se
réessaie toutes les dix minutes.

```sh
kubectl -n support exec waqf-0 -c backup -- bash /etc/waqf/backup.sh check && echo "moins de 36 h"
kubectl -n support exec waqf-0 -c backup -- bash /etc/waqf/backup.sh now     # une tout de suite
```

**Ce n'est pas suffisant seul** : ces sauvegardes sont dans le même cluster, et les fichiers des emails n'y sont pas. Réglez la copie
ci-dessous, gardez les secrets ailleurs, et programmez si possible des instantanés des trois disques (`VolumeSnapshot`, ou l'outil de
votre hébergeur) : c'est le retour le plus rapide.

### Copie chiffrée hors du cluster

Chaque nuit, la dernière sauvegarde et les fichiers des emails partent, chiffrés, vers un stockage S3 qui interdit de les effacer pendant
30 jours. Mêmes protections, mêmes limites et même coût que sur une machine : [`OPERATIONS.md`](OPERATIONS.md) §3, « Copie hors du serveur ».

1. **Sur votre ordinateur**, suivre les étapes 1 à 3 de cette page : la clé de chiffrement, l'espace verrouillé
   (`deploy/offsite-bucket.sh`), et une clé d'accès qui sait **seulement déposer**. Le rôle AWS sans clé n'est pas encore pris en charge ici.
2. **Enregistrer la clé d'accès** dans le cluster ; rien ne s'affiche :

   ```sh
   bash deploy/helm/create-secrets.sh support --offsite
   ```

3. **Ajouter à `mes-reglages.yaml`**, puis relancer la commande `helm upgrade` de l'installation :

   ```yaml
   offsite:
     url: https://s3.eu-west-3.amazonaws.com/mon-espace
     region: eu-west-3
     recipient: age1… # la clé PUBLIQUE ; la clé privée reste chez vous
   ```

4. **Lancer la première copie** sans attendre la nuit, et lire ce qu'elle dit. Elle commence par vérifier que la clé ne sait ni lire ni effacer :

   ```sh
   kubectl -n support exec waqf-0 -c backup -- bash /etc/waqf/backup.sh now
   kubectl -n support delete job premiere-copie --ignore-not-found
   kubectl -n support create job --from=cronjob/waqf-offsite premiere-copie
   kubectl -n support wait --for=condition=Ready pod -l job-name=premiere-copie --timeout=3m
   kubectl -n support logs -f job/premiere-copie
   ```

5. **La relire une fois** sur votre ordinateur (« Relire la copie », même page) : une copie jamais relue ne compte pas. Y vérifier aussi le verrou, et
   ajouter le fournisseur à la page de confidentialité.

La copie demande 4 Gio libres de plus que les sauvegardes sur le disque `backups`. Un essai raté se refait seul deux fois, puis la nuit suivante. La commande `backup.sh check` ci-dessus échoue aussi quand la dernière copie
réussie a plus de 36 h : branchez-la sur votre surveillance. Pour arrêter la copie, vider `offsite.url`.

**Ce que cela change dans le cluster.** La copie tourne dans un pod à part, qui sort vers le Web (port 443, et celui du stockage) ;
la règle du pod de l'application ne bouge pas. Il lit les sauvegardes et les fichiers des emails sans pouvoir les modifier, et ne joint ni la base
ni ses mots de passe. Pris en défaut, il pourrait remplir le disque des sauvegardes, donc les faire échouer. La règle réseau peut prendre quelques secondes à s'appliquer à un pod qui démarre. Il tourne sur la même machine
que l'application, dont il partage les disques (`ReadWriteOnce` ; `ReadWriteOncePod` ne marche pas). Avec plusieurs machines, une mise à
jour lancée **pendant** une copie peut faire repartir l'application ailleurs, où elle attendrait ses disques jusqu'à la fin de la copie, 6 heures
au plus : le chart l'évite de son mieux, le sûr est de supprimer d'abord le job (la copie reprend la nuit suivante). Sur des machines avec
SELinux (Bottlerocket, RHEL), partager un disque entre deux pods n'a pas été essayé. L'outil de chiffrement (`age`) est téléchargé une fois
chez GitHub et comparé à son empreinte avant chaque usage ; sans accès à GitHub, donner votre adresse dans `offsite.ageUrl`.

**Restaurer depuis cette copie** : « Cluster perdu » ci-dessous. Elle se remet aussi en service sur une simple machine (`waqf restore --from`,
[`INSTALLER.md`](INSTALLER.md)) ; y vérifier ensuite l'envoi de chaque boîte, si une restauration le tenait coupé.

### Restaurer

```sh
bash deploy/helm/restore.sh support
```

Votre accès au cluster doit permettre `exec`, supprimer le pod et lire le Secret (`--from` le modifie aussi). La commande montre les sauvegardes, demande laquelle, puis demande d'écrire l'adresse du site avant de changer quoi que ce soit
(installée sous un autre nom : `WAQF_RELEASE=<nom>` devant).

1. La sauvegarde est chargée **à côté** de la base en service et vérifiée, pendant que l'application tourne. Une sauvegarde d'une version
   plus récente que celle en service est refusée.
2. Le pod redémarre. Avant l'application, la base en service est sauvegardée, puis remplacée d'un seul geste. Si cette sauvegarde échoue,
   la restauration est abandonnée.
3. Si l'application ne démarre pas sur la base restaurée, la commande remet celle d'avant, et le pod redémarre encore.

**Poste éteint ou connexion coupée en chemin** : relancer la même commande, elle reprend où elle en était. C'est elle qui surveille le
redémarrage et remet la base d'avant : tant qu'elle n'est pas relancée, une application en panne le reste. Une restauration demandée dont
le pod n'a pas redémarré dans l'heure est oubliée.

Arrêtée avant la demande (terminal fermé, Ctrl-C, mot de passe d'une boîte illisible), la commande retire la sauvegarde qu'elle venait de
charger (jamais une restauration demandée ou faite depuis un autre poste). Si elle n'a pas pu le faire, le cluster la supprime de lui-même après un jour : c'est une copie de la base, personnes effacées depuis
comprises. Après une restauration annulée, la base remise est sauvegardée aussitôt.

**Aucune réponse ne part d'une base restaurée** : sa file contient des réponses peut-être déjà parties. Relisez les dernières demandes,
renvoyez ce qui manque, puis rallumez l'envoi :

```sh
bash deploy/helm/restore.sh support --resume
```

Les personnes effacées depuis la sauvegarde le sont de nouveau au démarrage. Le bot public s'arrête : le relancer depuis sa page.

**Disque de la base perdu** (« base vide alors que des sauvegardes existent ») : la même commande marche, même si l'application n'a jamais
démarré sur le disque neuf. La version de la sauvegarde n'est alors pas comparée : installez d'abord la même version, ou une plus récente.
**Disque des sauvegardes perdu aussi** : suivre « Cluster perdu », ou revenir à vos instantanés.

### Cluster perdu : repartir de la copie, dans un cluster neuf

Il faut la clé **privée** de la copie, une clé d'accès de **lecture** au stockage, et les secrets que vous aviez gardés à part. Au plus un jour de demandes est perdu.

1. **Éteindre l'ancien cluster** s'il existe encore : deux applications relèveraient les mêmes boîtes.
2. **Télécharger et ouvrir la copie** sur votre ordinateur : [`OPERATIONS.md`](OPERATIONS.md) §3, « Relire la copie », étapes 1 et 2. Le dossier
   obtenu est en clair.
3. **Remettre les secrets de l'ancien cluster** dans l'espace de noms du nouveau, à la place de `create-secrets.sh` :
   `kubectl -n support apply -f <votre copie de waqf-secrets>`, puis la même commande avec celle de `waqf-secrets-mailboxes`. S'ils sont perdus, ou si l'ancien serveur était une machine : lancer
   `create-secrets.sh`, puis ranger ceux que vous avez (`reply_key`, `ip_hash_key`), un par fichier, dans
   `secrets/` du dossier ouvert, et les mots de passe des boîtes (`mailbox-…`) dans `secrets/mailboxes/` ; la commande de l'étape 5 les enregistre.
4. **Installer** comme la première fois, avec le **même domaine** (sinon les clés d'accès de l'équipe ne marchent plus) et la même version ou une
   plus récente. Sans le réglage `offsite` pour l'instant, et sans demander le lien du premier compte.
5. **Restaurer**, en une commande :

   ```sh
   bash deploy/helm/restore.sh support --from <dossier ouvert>
   ```

   Elle demande si la copie vient de vous, l'envoie, la vérifie, puis demande l'adresse du site. Les fichiers des emails partent ensuite, chacun
   comparé à son empreinte. Des fichiers attendus par la base manquent à la copie : c'est dit avant la dernière question. Connexion coupée :
   relancer la même commande, seuls les fichiers qui manquent repartent. Si on renonce, les fichiers déjà envoyés restent sur le disque. La suite est celle d'une
   restauration ordinaire : base d'avant et secrets d'avant remis si l'application ne démarre pas, aucune réponse ne part avant `--resume`.
6. **Supprimer le dossier ouvert**, puis remettre `offsite` (et sa clé : `create-secrets.sh support --offsite`) et relancer `helm upgrade`.

Le disque `files` doit tenir tous les fichiers des emails, plus 2 Gio. Une personne effacée **après** la nuit choisie reviendrait : voir « Relire la copie », étape 3.
Une boîte déjà coupée quand la copie a été faite, par une restauration d'avant, n'est pas rallumée par `--resume` : vérifier l'envoi de chaque boîte.

### Exercice de restauration

Une fois par semaine, le conteneur `backup` rejoue la dernière sauvegarde de nuit dans une base jetable, sans toucher au service. Il contrôle
le schéma, le journal d'audit, les comptes et les clés d'accès, puis les fichiers des emails : tous présents, et 2 000 relus en entier, tirés au hasard. Un échec se réessaie le lendemain. Le résultat (`OK …` ou `ECHEC …`), et
l'exercice à la demande :

```sh
kubectl -n support exec waqf-0 -c backup -- cat /backups/waqf/restore-check.last
bash deploy/helm/restore.sh support --check
```

Rien ne prévient tout seul d'un échec : branchez la première commande sur votre surveillance. Les fichiers relus sont ceux du disque en
service, pas leur copie hors du cluster. L'exercice demande une place libre de trois fois la taille de la base sur son disque.

`helm uninstall` garde les trois disques et les secrets. Pour tout effacer, il faut supprimer les `PersistentVolumeClaim` à la main.

## Ce qui est moins isolé que sur une machine

- **L'aperçu des images et des PDF** (`imagePreviews`, allumé) : sur une machine, le programme qui ouvre ces fichiers, venus d'inconnus, n'a
  **aucun réseau**. Dans un pod, le réseau est commun : s'il était pris en défaut, il pourrait joindre l'application et sortir vers les ports du
  courrier et le DNS. Il n'a toujours ni secret, ni accès à la base, ni aux emails gardés. Pour le retirer : `imagePreviews: false` ; les agents
  voient alors le nom des fichiers, pas leur contenu.
- **La limite de sortie** vaut pour tout le pod et dépend du réseau du cluster (contrôle ci-dessus). Sur une machine, elle est posée et vérifiée par nos scripts.
- **Entre l'entrée et le pod**, le trafic est en clair dans le réseau du cluster.
- **Les administrateurs du cluster** peuvent lire les secrets et les disques. Chiffrez les disques et les secrets du cluster (réglage de l'hébergeur).
- **L'antivirus** des pièces jointes n'est pas encore proposé ici : les originaux restent fermés.
