-- P1-T15 — Historique d'une adresse : la page d'une demande cherche les contacts provisoires (widget, F-WIDGET-4b) qui
-- portent une de ses adresses. Sans index, chaque ouverture d'une demande relirait toute la table des contacts.
-- Index partiel : seuls les contacts provisoires ont une adresse non confirmée.

CREATE INDEX contacts_unverified_email_idx ON public.contacts (unverified_email) WHERE unverified_email IS NOT NULL;
