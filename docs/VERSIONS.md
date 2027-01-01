# Versions

Une organisation suit ces versions, jamais chaque changement du code. Chacune a sa page sur GitHub (« Releases »), avec l'empreinte de son
image signée. **Publier une version** : ajouter en tête, dans une PR, un titre et ces quatre lignes, écrites pour quelqu'un qui n'est pas
développeur ; après la fusion, la CI publie l'image puis la page. Aucune autre étape, aucune étiquette à poser à la main.

- Le numéro monte toujours : le dernier chiffre pour des corrections, celui du milieu pour des nouveautés, le premier quand il faut agir.
- **Retour arrière** commence par « possible » ou « impossible » : la version d'avant marche-t-elle encore sur la base ? (OPERATIONS §2)
- **À faire avant** : « rien » tout seul s'il n'y a rien, et chacune de ces trois dernières lignes sans retour à la ligne. Toute autre phrase empêche l'installation automatique (P2-T52b) : l'écrire aussi quand un
  fichier posé par `setup-server.sh` change et qu'il faut le relancer.
- **Sécurité** commence par « oui » ou « non » : la version corrige-t-elle une faille ?
- Un nouveau numéro va dans sa propre PR, jamais avec un changement de `.github/workflows/` : GitHub peut alors refuser la page.
- Une version dont la CI échoue n'est jamais publiée : corriger, puis prendre le numéro suivant.

## 0.10.0 (1 janvier 2027)

- **Ce qui change** : une commande `waqf` pour le serveur (état, mise à jour, retour arrière, sauvegarde, restauration, copie chez un autre fournisseur, changement d'adresse) ; installation sur Debian ou Ubuntu, depuis votre propre copie du dépôt, avec un modèle pour AWS, ou dans un cluster avec Helm (plusieurs boîtes mail, copie chiffrée hors du cluster, restauration, avis de nouvelle version). Réglé à l'écran : boîtes mail, sites autorisés, droits de chaque rôle, mises à jour, logo et couleur, horaires de l'équipe dits au public, bot montré au public. Pour l'équipe : écrans des demandes, des réglages et des chiffres plus simples ; bouton « Demander », qui comprend un ordre écrit comme « ouvre les réponses types » ; dernier texte gardé quand la page se recharge ; fiches contact à fusionner ou à corriger ; chiffres de l'équipe sur toute installation ; export du journal d'audit ; anciennes demandes rendues anonymes, en option. Pour le public : centre d'aide, formulaire et suivi plus clairs, avec toujours un moyen d'écrire à l'équipe quand le formulaire est allumé. Bot : éditeur plus simple, à plusieurs, qui montre ce que voient les visiteurs et compare deux versions. IA, éteinte au départ : modèle du serveur ou service extérieur choisi par fonction, essai sans risque, résumé d'un échange, traduction d'un message et de sa réponse ; une question religieuse doit aller à une personne, mais ce filtre n'est pas parfait : le mesurer avant d'allumer. Deux nouveaux comportements à connaître : les emails de plus de 24 mois sont rangés dans un dossier d'archives de la boîte, sans rien supprimer (réglable, ou à éteindre) ; Ctrl + Entrée envoie la réponse, avec le même délai d'annulation que le bouton. L'outil est encore en construction.
- **À faire avant** : rien n'est à faire pour une nouvelle installation. Serveur déjà en 0.9.0 : faire cette mise à jour à la main, puis relancer `setup-server.sh` une fois, qui pose la commande `waqf` et la minuterie des mises à jour (OPERATIONS §2).
- **Retour arrière** : possible, avec des gestes avant si une boîte mail a été ajoutée, son mot de passe changé, ou l'antivirus, l'IA ou le relais d'IA allumés ; les droits des rôles, le bot public, les sites autorisés et les horaires de l'équipe réglés à l'écran ne s'appliquent plus à la 0.9.0. Lire OPERATIONS §2, « Revenir à la 0.9.0 ».
- **Sécurité** : oui. Un email reçu, écrit exprès, pouvait faire échouer le nettoyage de sa mise en page (alerte RUSTSEC-2026-0756) ; l'outil restait debout et gardait le message en texte seul.

## 0.9.0 (30 décembre 2026)

- **Ce qui change** : première version numérotée. L'outil est encore en construction : à réserver à un essai.
- **À faire avant** : rien pour une nouvelle installation. Serveur installé avant le 29 décembre 2026 : lancer d'abord `rename-stack.sh` (OPERATIONS §2).
- **Retour arrière** : impossible, aucune version numérotée ne la précède.
- **Sécurité** : non.
