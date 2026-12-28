# Intégrer le formulaire de contact (P3-T4)

Le formulaire est **éteint par défaut** : ses adresses répondent 404 et aucun bouton n'apparaît. Seul un propriétaire l'ouvre, dans
« Réglages », « Site public » (conditions : `docs/OPERATIONS.md` §2). La page donne la ligne à copier.

Dans ce qui suit, `https://<outil>` est l'adresse de l'outil de support.

## Sur un site web : le bouton

```html
<script src="https://<outil>/w/v1/button.js" defer></script>
```

- Le bouton « Aide » ouvre un accueil court : bulletins en cours, recherche du centre d'aide, « Écrire à l'équipe ».
- Le site doit figurer dans « Sites qui peuvent montrer le formulaire » (adresse exacte, sans chemin).
- Sans `type="module"` ni attribut `integrity`.
- Langue : `data-lang="ar"` sur la balise, sinon `<html lang>`, sinon le navigateur (français, arabe, anglais).
- Si le site a une CSP : ajouter `https://<outil>` à `script-src` et à `frame-src`.
- Le site ne lit jamais ce qui est tapé : la page vit dans un cadre d'une autre origine, sans cookie ni traceur.

## Dans l'application mobile : la page hébergée

Le bouton « Contacter le support » ouvre `https://<outil>/w/v1/form?lang=fr` (`fr`, `ar` ou `en` ; sans `lang`, la langue
de l'appareil). C'est la page du cadre, ouverte seule : aucun réglage `widget_origins` n'est nécessaire.

- **Le plus sûr** : l'ouvrir dans le navigateur du téléphone, ou son onglet intégré (Custom Tabs, `SFSafariViewController`).
- **Vue web** : activer JavaScript (sinon la page ne montre que l'adresse où écrire), le choix de fichiers, et l'ouverture
  des liens `target="_blank"` (politique de confidentialité). Rien n'est gardé dans l'appareil.
- L'application n'ajoute rien à l'adresse (ni email, ni identifiant) : la page ne lit que `lang`.

## Essayer avec la page de démonstration

`docs/demo/formulaire.html` imite un site externe. Sur un poste de développement, avec l'outil sur `http://localhost:8081`
et `widget_origins` qui contient `http://localhost:8095` :

```sh
python3 -m http.server 8095 --bind 127.0.0.1 --directory docs/demo
```

puis ouvrir `http://localhost:8095/formulaire.html`. Pour un autre serveur, changer la seule balise `<script>` et ajouter
l'origine de la démonstration à `widget_origins`. Ne pas la poser sur un site de l'association.
