# La pile fournit un service de voix, éteint au départ : whisper.cpp et whisper small, remplaçables par réglage

- Sujet : IA et bot
- Raison : « Parler » n'avait aucun serveur à joindre. whisper small tient en 0,4 Gio et répond en 2 à 3 s sur 4 cœurs ; medium entend un peu mieux les nombres (27 sur 32 au lieu de 24) mais prend trois fois plus de temps, jusqu'à 40 s, au-delà des 30 s d'attente de l'outil. Image officielle plutôt qu'une image à nous, qui serait à compiler et à publier à chaque correctif ; elle est grosse (1,7 Go) et porte des failles connues, donc ni secret, ni sortie, ni droit, et `app` seul la joint, avec des sons dont il a vérifié la forme. Le modèle est un fichier à part, à l'empreinte vérifiée. Un autre modèle ou un autre serveur est un réglage
- Décidé par : architecte, autorisation du propriétaire du 2 janvier 2027 (voix avant la production)
- Référence : P1-T25, ADR 0021, ADR 0030
