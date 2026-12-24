-- P3-T3b — « Ce n'est pas moi » (SPEC F-WIDGET-4b) : instant où la personne qui a reçu le lien de suivi a dit que la demande n'est
-- pas la sienne. Un fait qui reste, même si l'équipe sort la demande des indésirables : l'agent doit le lire avant d'écrire.
ALTER TABLE public.conversations ADD COLUMN disowned_at timestamptz;
GRANT UPDATE (disowned_at) ON public.conversations TO app_rw;
