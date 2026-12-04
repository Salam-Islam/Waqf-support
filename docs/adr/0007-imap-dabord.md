# ADR 0007 — Réception IMAP d'abord, autres sources ensuite

- Statut : accepté
- Décision : le premier adaptateur `InboundMailSource` est IMAP IDLE (LOGIN/PLAIN sur TLS et XOAUTH2), et l'envoi passe par SMTP. Les tests d'intégration utilisent Stalwart et Mailpit.
- Pourquoi :
  - fonctionne avec les boîtes de test du propriétaire ;
  - la bascule chez l'association se fait sans changement DNS ;
  - retour arrière trivial ;
  - les emails non traités restent sur le serveur mail en cas de panne.
- Plus tard : JMAP, ou un webhook entrant (SES, Postmark), sur le même port.
