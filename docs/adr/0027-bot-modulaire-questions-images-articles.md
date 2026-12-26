# ADR 0027 — Bot modulaire : questions au visiteur, listes sans demande, images, articles, vidéos, et l'éditeur avant la mise en ligne

- Statut : accepté (26 décembre 2026, demande et accord du propriétaire du même jour). Change le **point 5** de l'ADR 0019 (« aucun bloc ne pose de
  question libre »), la décision W5, et l'ordre de livraison choisi le 24 décembre. Le reste des ADR 0016, 0019 et 0024 demeure.
- Contexte : le propriétaire veut une page où l'équipe compose tout le bot (boutons, liens, articles, images, retour en arrière), avec
  l'aperçu, et où le visiteur saisit des informations reprises dans les messages. Le catalogue de l'ADR 0019 n'a ni image, ni article, ni lien,
  ni question autre qu'un identifiant numérique ; ces questions étaient refusées pour ne pas ouvrir une collecte de données personnelles.

## Décision

1. **Six blocs de plus** : Question, Image, Article, Vidéo, Lien, Ajouter à une liste. Le bloc Identifiant devient un type de Question ; Marquer
   devient « Classer la demande » (étiquette, thème, produit, priorité). Image, Article, Vidéo et Lien se traversent comme un Message : ils s'affichent sur le même écran que le bloc suivant.
2. **Une question a un type en liste fermée** (texte court, texte long, nombre, date, email, identifiant numérique), cinq questions au plus sur un chemin.
   Ses réponses **restent dans la page du visiteur** jusqu'à ce qu'il envoie sa demande : ni requête, ni cookie, ni stockage du navigateur,
   ni compteur. Celui qui part sans écrire ne laisse rien.
3. **Le formulaire devient le dernier écran de la page du parcours**, au lieu d'une autre page : les réponses n'ont donc à passer ni par une
   adresse ni par le stockage du navigateur.
4. **Une réponse s'insère dans un texte suivant** comme du texte, par un script court (`textContent`), avec un mot de remplacement choisi par
   l'équipe si la question est passée. Le script n'a aucune règle de parcours : Rust rend toujours tous les écrans et tous les liens.
5. **Le serveur revérifie** chaque réponse reçue avec la version suivie : question existante et atteignable, type, longueur. Il garde le numéro du bloc et la
   valeur ; l'intitulé se lit dans la version. Même durée de vie, même effacement et même export que les messages.
6. **Ajouter ou modifier une question est un changement à risque** : accord d'une deuxième personne, comme pour l'identifiant (V1).
7. **Une liste reçoit ce qui n'attend pas de réponse** (une idée, par exemple) : le bloc finit le parcours, le visiteur appuie sur « Envoyer »,
   puis lit un remerciement. Aucune demande, aucun email, aucune alerte. L'envoi passe par les mêmes protections que le formulaire.
8. **Une vidéo est un lien vers YouTube**, jamais un lecteur dans la page : ni traceur, ni ouverture de la CSP.
9. **L'éditeur complet passe avant la mise en ligne du bot.** L'ancien outil continue de servir les visiteurs pendant ce temps (V6).

## Conséquences

- Le fichier d'échange passe au format 3 ; les formats 1 et 2 restent lisibles. Aucune version n'est en ligne : pas de double écriture.
- La politique de confidentialité dit, avant la mise en ligne, que les réponses au bot sont jointes à la demande.
- Sans JavaScript, une question se passe et les textes prennent le mot de remplacement ; la page le dit déjà pour le formulaire.
- Une image peut contenir un numéro ou une adresse que la vérification ne lit pas : la relecture la montre en grand.
- Le bot arrive en ligne plus tard qu'avec l'ordre du 24 décembre.

## Options écartées

- **Enregistrer chaque réponse dès la saisie** (Intercom) : garderait les données de personnes qui n'ont rien envoyé.
- **Une idée rangée comme une demande étiquetée** : elle resterait dans la file, avec un délai et une réponse attendue.
- **Demander un mot de passe, une pièce ou un moyen de paiement** : jamais ; la vérification le conseille et la deuxième personne y veille.
- **Condition sur une réponse tapée** : un choix qui change la suite se fait par des boutons. À revoir avec le bloc Condition (W4).
- **Bibliothèque de canevas** : même raison que dans l'ADR 0019.
