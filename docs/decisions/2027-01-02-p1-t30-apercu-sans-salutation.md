# L'aperçu d'une demande saute la salutation d'ouverture, et seulement si elle est certaine

- Sujet : Conception et fiabilité
- Raison : dans la file, les lignes commençaient presque toutes par « Salam aleykoum » et cachaient la demande. Une liste fermée de mots, dans `domain`, sans IA ; au moindre doute le texte reste entier ; le message ouvert n'est jamais touché. Écarté : couper à la première virgule, qui perdrait de vraies demandes
- Décidé par : architecte
- Référence : P1-T30, AC-INBOX-25
