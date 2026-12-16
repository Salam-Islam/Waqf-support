# ADR 0005 — IA sans outils, à sortie contractuelle vérifiée par du code

- Statut : accepté ; modèles par défaut remplacés par l'ADR 0018 (16 déc. 2026 : port compatible OpenAI, modèle local d'abord)
- Décision : les LLM ne reçoivent aucun outil et produisent un JSON conforme à un schéma. Des vérifications pures (`ai::verify`, V1 à V10) contrôlent :
  - les citations : sous-chaînes exactes des sources ;
  - les URL : liste blanche ;
  - les gardes horaire, religieuse et sensible ;
  - la langue.
- Modèles par défaut : Claude Haiku 5.5 pour le bot, Sonnet 5.5 pour les brouillons, Opus 5.5 pour l'évaluation. Ils sont configurables par tâche, derrière le port `LlmClient`.
- Pourquoi : la sécurité ne doit pas dépendre du prompt (injection). Les réponses doivent être justes et traçables.
- Conséquence : l'IA s'abstient souvent au début, ce qui est voulu. On améliore la base de connaissances plutôt que le prompt.
