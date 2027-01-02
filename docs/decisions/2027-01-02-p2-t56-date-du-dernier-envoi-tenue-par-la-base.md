# La date du dernier envoi de chaque boîte est tenue par la base, dans une table à part

- Sujet : Conception et fiabilité
- Raison : la chercher relisait tous les envois (0,6 s à 360 000 demandes). Un déclencheur l'écrit dans la transaction du départ, donc elle reste juste même après un retour à la version d'avant. Écartés : une colonne de `mailboxes` (la relève tient cette ligne pendant un lot, et un email déjà parti aurait pu finir en « résultat inconnu » à force d'attendre) ; un index seul (une boîte qui n'a jamais rien envoyé ferait relire tous les envois).
- Décidé par : architecte
- Référence : P2-T56e, migration 0217
