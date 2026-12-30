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

## 0.9.0 (30 décembre 2026)

- **Ce qui change** : première version numérotée. L'outil est encore en construction : à réserver à un essai.
- **À faire avant** : rien pour une nouvelle installation. Serveur installé avant le 29 décembre 2026 : lancer d'abord `rename-stack.sh` (OPERATIONS §2).
- **Retour arrière** : impossible, aucune version numérotée ne la précède.
- **Sécurité** : non.
