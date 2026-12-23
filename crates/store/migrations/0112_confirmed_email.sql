-- P3-T3a — Adresse de l'expéditeur confirmée par le lien de suivi (SPEC F-WIDGET-4b). La réponse reste envoyée à l'adresse
-- tapée dans le formulaire, même si la fiche rejointe en a d'autres. L'adresse retirée de la fiche s'oublie ici aussi.
ALTER TABLE public.conversations
  ADD COLUMN confirmed_email citext REFERENCES public.contact_emails(email) ON UPDATE CASCADE ON DELETE SET NULL;
CREATE INDEX conversations_confirmed_email_idx ON public.conversations (confirmed_email) WHERE confirmed_email IS NOT NULL;

-- app_rw : rattacher la demande et ses messages à la fiche de l'adresse.
GRANT UPDATE (confirmed_email) ON public.conversations TO app_rw;
GRANT UPDATE (author_contact_id) ON public.messages TO app_rw;
-- L'oubli de l'adresse (ON DELETE) s'exécute au nom du propriétaire de la table et recalcule sa colonne de recherche.
GRANT EXECUTE ON FUNCTION public.search_normalize(text) TO migrator;
