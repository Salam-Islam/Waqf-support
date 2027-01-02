# Proposer une étiquette reste éteint quand on allume l'IA, et ne prend que la moitié des appels du jour

- Sujet : Données et vie privée
- Raison : c'est la seule fonction qui lit un message sans qu'un agent le demande ; allumer l'IA ne doit donc pas l'allumer aussi. La page de confirmation et la politique de confidentialité le disent. L'autre moitié des appels reste aux brouillons, traductions et résumés que les agents demandent, même un jour d'afflux ; avec un petit plafond, il reste toujours de quoi proposer une réponse. Écarté : un second plafond à régler, pour une fonction dont le coût est d'un appel par demande
- Décidé par : architecte (délégation du propriétaire)
- Référence : P6-T4a, `domain::ai_use`, docs/AI.md §4
