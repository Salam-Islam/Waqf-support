# La même pile sert à l'essai et à la production, sans fichier de production à part

- Sujet : Hébergement
- Raison : la pile de `deploy/stack` est celle qui est installée, mise à jour et restaurée chaque semaine ; un second fichier aurait ses propres défauts, jamais essayés. Écarté : le `deploy/compose.yaml` prévu au début, avec pgBackRest. La liste de mise en production est un seul document, pour que l'équipe qui héberge n'ait pas à réunir six guides.
- Décidé par : architecte
- Référence : P8-T0a, `docs/MISE_EN_PRODUCTION.md`
