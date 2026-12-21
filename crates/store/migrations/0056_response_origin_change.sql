-- P1-T21f4b (ADR 0022 point 2) — Changer l'original d'une réponse : app_rw peut changer sa langue d'origine (geste de
-- qui peut modifier la réponse, vérifié par `store::responses::set_origin`, journalisé). Les révisions restent
-- immuables : le geste n'en ajoute que de nouvelles.
GRANT UPDATE (source_lang) ON public.responses TO app_rw;
