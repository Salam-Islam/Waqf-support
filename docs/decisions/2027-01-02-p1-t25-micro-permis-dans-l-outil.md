# Le navigateur peut ouvrir le micro sur les pages de l'outil, et nulle part ailleurs

- Sujet : Sécurité
- Raison : l'en-tête `Permissions-Policy` interdisait le micro partout. Il l'autorise maintenant à notre seule origine, sur les seules pages qui portent le bouton « Parler » (session, droit de répondre, voix allumée). Le navigateur demande encore l'accord de la personne, et l'écoute ne commence qu'à l'appui. Écarté : l'autoriser sur toutes les pages, qui l'aurait ouvert aussi au formulaire public et à la connexion
- Décidé par : architecte, autorisation du propriétaire du 2 janvier 2027
- Référence : P1-T25, ADR 0021
