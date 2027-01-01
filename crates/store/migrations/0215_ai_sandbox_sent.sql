-- P6-T12b (ADR 0031 §4) — Un essai de l'IA garde le texte exact parti vers le service extérieur, pour le montrer. Nul : rien
-- n'est parti, sauf arrêt brutal de l'application pendant l'essai.
ALTER TABLE public.ai_sandbox ADD COLUMN sent text;
GRANT UPDATE (sent) ON public.ai_sandbox TO app_rw;
