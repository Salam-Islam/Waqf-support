-- P1-T21f2b (ADR 0022) — Réglages de l'équipe : une seule ligne. Pour l'instant, la langue d'origine des nouvelles
-- réponses types (français au départ). Changer ce réglage ne touche aucune réponse existante.
CREATE TABLE public.team_settings (
  singleton             boolean PRIMARY KEY DEFAULT true CHECK (singleton),
  responses_source_lang text NOT NULL DEFAULT 'fr' CHECK (responses_source_lang ~ '^[a-z]{2,3}$')
);
INSERT INTO public.team_settings DEFAULT VALUES;

ALTER TABLE public.team_settings OWNER TO migrator;

-- app_rw : lit les réglages et change la langue ; la ligne unique ne s'ajoute ni ne s'efface. app_ro : aucun droit.
GRANT SELECT ON public.team_settings TO app_rw;
GRANT UPDATE (responses_source_lang) ON public.team_settings TO app_rw;
