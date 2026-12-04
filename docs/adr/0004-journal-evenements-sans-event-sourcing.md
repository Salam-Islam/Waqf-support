# ADR 0004 — État courant + journal d'événements (sans event sourcing complet)

- Statut : accepté
- Décision : l'état courant vit dans les tables, et chaque commande acceptée écrit aussi ses événements dans `conversation_events`, en ajout seul et dans la même transaction. On ne reconstruit jamais l'état en rejouant les événements.
- Pourquoi : on obtient l'audit, la chronologie et les notifications sans gérer les versions de schéma d'événements ni les projections reconstruites. C'est ce qu'il faut pour une équipe bénévole.
- Conséquence : la cohérence entre l'état et les événements est garantie par la transaction et testée par la simulation.
