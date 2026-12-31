-- P6-T2b3 (ADR 0029) : une réponse écrite pour après une action de l'équipe (« votre mosquée est corrigée »). Vraie seulement une
-- fois l'action faite : l'IA, qui ne sait pas si elle l'est, ne la lit jamais.
ALTER TABLE public.responses ADD COLUMN after_action boolean NOT NULL DEFAULT false;
COMMENT ON COLUMN public.responses.after_action IS 'écrite pour après une action de l''équipe : jamais donnée à l''IA';
GRANT UPDATE (after_action) ON public.responses TO app_rw;
