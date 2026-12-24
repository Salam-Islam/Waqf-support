# ADR 0024 — Rust partout, JavaScript simple et court dans le navigateur

- Statut : accepté (24 décembre 2026, demande du propriétaire). Remplace la ligne « Widget : TypeScript strict, web component, esbuild » de la
  pile et la **décision 7** de l'ADR 0019 (canevas en TypeScript). Prolonge les ADR 0001 et 0003.
- Contexte : la pile de départ prévoyait TypeScript et esbuild pour deux morceaux pas encore écrits, le formulaire à poser sur les sites et
  l'éditeur visuel du bot. Le propriétaire demande de ne pas ajouter de langage sans nécessité, et de choisir le plus fiable, puisque le code
  est écrit et tenu par une IA. L'outil a déjà huit scripts JavaScript servis tels quels, sans construction ni paquet.

## Décision

1. **Un langage pour tout ce qui décide : Rust.** Règles, textes, mise en page, vérifications et calculs restent côté serveur, où le
   compilateur, les tests et les preuves les contrôlent. Un script n'est que confort ou transport.
2. **Dans le navigateur, du JavaScript simple** : fichiers écrits à la main, servis tels quels. Ni TypeScript, ni esbuild, ni autre outil de
   construction, ni paquet npm dans l'image. Le code servi est exactement le code relu.
3. **Le formulaire du site est une page de l'outil, montrée dans un cadre (iframe).** Rust produit la page (gabarits askama, textes Fluent, arabe
   de droite à gauche). Le site hôte ne charge qu'un petit script qui pose le bouton et ouvre le cadre au clic. C'est la même page que la page
   hébergée prévue pour l'application mobile (P3-T4).
   - Le site hôte, ou un script piraté sur ce site, ne peut pas lire ce qui est tapé : l'origine est différente. Un web component ne le garantit
     pas (le Shadow DOM n'est pas une frontière de sécurité).
   - Le formulaire garde sa propre CSP et envoie à sa propre origine : l'ouverture CORS n'est plus nécessaire. `widget_origins` dit alors quels
     sites peuvent montrer la page (`frame-ancestors`).
   - Restent en JavaScript : la preuve de travail, l'envoi des fichiers, l'ouverture et la fermeture du cadre.
4. **Le parcours public du bot** suit la même voie : Rust rend d'un coup tous les écrans du parcours dans ce cadre, un seul visible ; un clic
   montre le suivant, sans requête. L'ADR 0016 (décision 6) reste en vigueur : table d'écrans compilée une fois, reçue en une fois, un seul moteur.
5. **L'éditeur visuel du bot** : positions calculées par `domain` (`bot::graph::layout`, déjà écrit), dessin SVG rendu par le serveur. Le script ne
   fait que déplacer, zoomer et envoyer le geste ; `domain` décide. L'essai technique P5-T11a le confirme avant d'aller plus loin.
6. **Règles pour chaque script** : aucune insertion de HTML, aucun `eval`, aucun stockage de données personnelles, aucune règle métier, limites
   lues dans la page (écrites par le serveur depuis `domain::limits`), parcours essayé dans un vrai navigateur en français et en arabe.

Les tests de navigateur (`e2e/`) gardent Playwright et ses fichiers `.ts` : outil de test, jamais dans l'image.

## Conséquences

- (+) Aucune dépendance ni étape de construction en plus, donc aucune nouvelle prise pour une attaque par npm.
- (+) Textes, langues et accessibilité partagés avec le reste de l'outil et testés en Rust.
- (−) Sans vérification de types dans les scripts, une faute n'apparaît qu'à l'exécution : d'où des scripts courts et l'essai au navigateur.
- (−) Un cadre demande de gérer sa hauteur, le clavier (Échap, retour au bouton) et les petits écrans ; à essayer dès le premier lot.
- (−) Sans JavaScript, le formulaire ne peut pas calculer sa preuve : la page le dit et donne l'adresse où écrire.

## Options écartées

- **TypeScript et esbuild** : repèrent des fautes de types, mais ajoutent un langage, deux paquets npm et une étape entre le code relu et le
  code servi, pour quelques centaines de lignes.
- **Rust compilé en WebAssembly** : même langage partout, mais il faut quand même du JavaScript pour la page, un outil de construction de plus, un
  fichier plus lourd et une CSP plus ouverte (`wasm-unsafe-eval`).
- **Web component dans la page du site** : pas de cadre à gérer, mais le site hôte voit tout ce qui est tapé, et les textes seraient écrits une
  deuxième fois en JavaScript.

## Révision

Si les scripts d'une même page dépassent environ 1 000 lignes, ou si deux erreurs de types arrivent jusqu'à l'utilisateur, reposer la question.
