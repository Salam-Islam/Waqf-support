# ADR 0010 — Hébergement sur VPS européen ; licence proposée AGPL-3.0

- Statut : proposé (à valider par l'association)
- Hébergement :
  - un VPS dans l'UE (par défaut OVHcloud VPS-2 : 4 vCores, 8 Go, 7,21 € HT/mois) ;
  - Docker Compose ;
  - stockage objet S3 dans l'UE ;
  - sauvegardes chez un second fournisseur.
- Pourquoi pas Hetzner par défaut : depuis juin 2026, Hetzner affiche une disponibilité limitée de ses offres « Cost-Optimized ». Il reste un plan B.
- Pourquoi pas AWS par défaut : 5 à 10 fois plus cher pour cette charge, sauf si l'association dispose déjà de comptes ou de crédits.
- Licence : AGPL-3.0, cohérente avec un Waqf. Elle garantit que les améliorations restent ouvertes et permet de réutiliser légalement du code AGPL d'autres helpdesks.
