# Un écran attend le calcul des retards d'un autre 5 secondes au plus

- Sujet : Conception et fiabilité
- Raison : un calcul bloqué pouvait retenir chaque page jusqu'à une minute. 5 s laissent passer deux calculs, même dix fois plus lents que mesuré ; au-delà, la page « indisponible pour le moment » (503) vaut mieux qu'une page figée. C'est une protection, pas un réglage.
- Décidé par : architecte
- Référence : P2-T56e, `domain::limits::LATE_COUNTS_WAIT`
