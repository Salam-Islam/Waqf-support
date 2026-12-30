-- P4-T4e — Corriger un bulletin déjà créé (SPEC F-BULLETIN-1) : ses textes, sa gravité, ses symptômes et, tant qu'il est
-- un brouillon, sa durée prévue. Un texte se retire quand sa langue est vidée ; un bulletin ne se supprime jamais. Un
-- bulletin échu ou clos ne se corrige plus : `store::bulletins::correct` le refuse sous verrou.
GRANT UPDATE (title, message, workaround), DELETE ON public.bulletin_texts TO app_rw;
GRANT UPDATE (severity, symptoms, lasts_hours) ON public.bulletins TO app_rw;
