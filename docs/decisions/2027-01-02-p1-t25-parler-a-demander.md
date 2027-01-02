# On peut parler à « Demander » dès la V1 : la voix est lue par un modèle du serveur, et tout attend Valider

- Sujet : IA et bot
- Raison : le propriétaire veut la voix avant la production. Un mot se perd parfois (« 1010 » entendu « 110 »), donc même ouvrir une page attend la personne. Modèle déclaré à part (`[voice]`) : il est quinze fois plus petit que celui du texte et sert sans lui. Écartés : la dictée du navigateur, qui peut envoyer la voix à son éditeur, et un service extérieur, tant que les conditions de l'ADR 0021 ne sont pas remplies
- Décidé par : propriétaire (« je préfère le faire avant la prod ») ; détails par l'architecte, autorisation du propriétaire du 2 janvier 2027
- Référence : P1-T25, ADR 0021, ADR 0030
