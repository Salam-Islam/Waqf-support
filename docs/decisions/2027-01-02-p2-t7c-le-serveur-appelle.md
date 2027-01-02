# Le serveur appelle l'autre machine, au lieu d'ouvrir `/tasksz` au public

- Sujet : Sécurité
- Raison : le silence alerte aussi quand la machine est éteinte, et rien de nouveau n'est joignable du dehors. Écarté : une adresse publique avec un jeton (une porte de plus, qui mesure l'effet d'une attaque), et notre propre outil d'alerte (Uptime Kuma, Healthchecks et les services en ligne le font déjà, avec le moyen de prévenir que chacun préfère). L'outil n'apprend que « bien » ou « à voir », jamais pourquoi.
- Décidé par : architecte
- Référence : P2-T7c, OPERATIONS §4
