-- P3-T1d — Formulaire de contact : au-delà de la limite par adresse, la réponse gardée (`Idempotency-Key`) ne mène à aucune
-- demande. Elle existe quand même : une relance, une clé réutilisée ou un défi déjà utilisé donnent ainsi la même réponse
-- que pour une demande ouverte, et personne n'apprend qu'on vient d'écrire avec cette adresse.
ALTER TABLE public.contact_form_replies ALTER COLUMN conversation_id DROP NOT NULL;
