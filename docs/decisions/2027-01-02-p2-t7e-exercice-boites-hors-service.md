# Un exercice de restauration met les boîtes mail hors service, par un mot de la commande

- Sujet : Conception et fiabilité
- Raison : la copie contient la vraie boîte ; restaurée telle quelle, une machine d'exercice la relève et lui écrit. Fermer des ports chez l'hébergeur dépend de la mémoire d'une personne, et chaque hébergeur le fait autrement. Écarté : couper les boîtes à toute restauration (après une vraie perte, l'équipe cesserait de recevoir sans le voir). Deux barrières : boîte hors service dans la base avant qu'elle serve, et mot de passe pas posé.
- Décidé par : architecte
- Référence : P2-T7e, OPERATIONS §3
