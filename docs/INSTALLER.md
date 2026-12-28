# Installer Waqf Support dans votre organisation

Guide court pour une première installation. Il suffit de savoir ouvrir une connexion SSH et copier des commandes. Le détail de chaque
étape, et tout ce qui vient après, est dans [`OPERATIONS.md`](OPERATIONS.md).

> **L'image de l'application est encore privée.** Le code est public, mais télécharger l'application prête à installer demande un accès,
> à demander au responsable du projet (« Accès à l'image », plus bas). L'outil n'est pas encore en production : à réserver à un essai.

## Ce qu'il faut

| Quoi | Détail |
|---|---|
| Une machine réservée à l'outil | Debian 13, processeur x86-64, 4 Go de mémoire (8 conseillés), 15 Go libres au moins. Un petit serveur loué (VPS) suffit. Kubernetes n'est pas pris en charge. |
| Un compte personnel sur cette machine | avec `sudo` et une **clé SSH**. Pas `root` : le script va lui fermer la porte, ainsi qu'aux mots de passe. |
| Un nom de domaine | par exemple `support.mon-association.org`, dont l'enregistrement DNS mène à la machine. |
| Une boîte mail | avec IMAP (port 993) et SMTP (port 465 ou 587), de préférence un mot de passe d'application. |

Si votre hébergeur ne donne que `root`, créez d'abord votre compte (remplacez `amina`), puis reconnectez-vous avec :

```sh
apt install sudo && adduser amina && adduser amina sudo
install -d -m 700 -o amina -g amina /home/amina/.ssh
install -m 600 -o amina -g amina /root/.ssh/authorized_keys /home/amina/.ssh/authorized_keys
```

## Installer

```sh
sudo apt update && sudo apt install -y git
git clone https://github.com/salam-islam/waqf-support
sudo bash waqf-support/deploy/install.sh --check   # contrôle la machine, ne change rien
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

## Brancher la boîte mail

Un écran est prévu (P2-T38). En attendant, trois commandes sur le serveur.

1. Le mot de passe de la boîte, tapé sans s'afficher :

   ```sh
   sudo bash -c 'umask 077; read -rs p && printf %s "$p" > /srv/waqf/secrets/mailbox-support && chown root:waqf-secrets /srv/waqf/secrets/mailbox-support && chmod 0440 /srv/waqf/secrets/mailbox-support'
   ```

2. Les serveurs de la boîte (remplacez les adresses par les vôtres) :

   ```sh
   sudo -u deploy -H /srv/waqf/staging/waqf-compose exec -T postgres sh -c 'PGPASSWORD=$(cat /run/secrets/migrator_password) psql -v ON_ERROR_STOP=1 -h /run/waqf-pg -U migrator -d waqf' <<'SQL'
   INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
   VALUES ('support@mon-association.org', 'mon-association.org', 'imap.hebergeur.example', 993, 'smtp.hebergeur.example', 587, 'mailbox-support', true);
   SQL
   ```

3. Redémarrer l'application : `sudo -u deploy -H /srv/waqf/staging/waqf-compose restart app`

Écrivez à la boîte depuis une autre adresse : le message doit apparaître dans « Libres » en quelques minutes. **Les réponses ne partent pas
encore** : l'envoi s'allume ensuite, avec un essai, en suivant « Activer l'envoi des réponses » dans [`OPERATIONS.md`](OPERATIONS.md) §2.
Ouvrez aussi la boîte une fois chez votre hébergeur, pour vérifier les noms des dossiers « Envoyés » et « Indésirables ».

## Si quelque chose bloque

Relancer `install.sh` est sans danger : il reprend une installation interrompue et ne modifie jamais une application déjà en service.

| Message | Quoi faire |
|---|---|
| « à corriger : … » | Rien n'a été changé. Corriger chaque point, puis relancer. |
| « image non lisible » | Accès manquant (voir plus haut), ou version pas encore publiée : attendre une heure et relancer ; si cela dure, `git -C waqf-support pull`, puis relancer. |
| « signature absente ou invalide », « image non signée » | Ne pas contourner. Relancer plus tard ; si cela dure, prévenir le projet. |
| « tests de fumée en échec » | Le plus souvent, le domaine ne mène pas encore à la machine, donc pas de certificat HTTPS. Vérifier le DNS (et une ancienne adresse IPv6 oubliée), attendre, relancer. |
| « pas de lien » | Un compte existe déjà, ou un premier lien est encore valable. Lien perdu : [`OPERATIONS.md`](OPERATIONS.md) §2. |

## Ensuite

- **Sauvegardes** : une par nuit, sur la même machine. Copiez-les régulièrement ailleurs : si la machine est perdue, elles le sont aussi.
- **Réglages** : nom de l'organisation, politique de confidentialité, délais et signature se règlent dans l'application, menu « Réglages ».
- **Mises à jour** : pas encore de versions numérotées (P2-T51) ni de mise à jour simple (P2-T52). En attendant, « Livraison du staging en
  une commande » dans [`OPERATIONS.md`](OPERATIONS.md) §2 sauvegarde, met à jour et revient seule en arrière en cas d'échec.
- Les dossiers et scripts portent encore le nom « staging » : c'est un reste de l'essai, sans effet sur votre installation.
