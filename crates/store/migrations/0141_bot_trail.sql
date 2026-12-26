-- P5-T4c — Parcours du bot suivi avant d'écrire (SPEC F-BOT-4) : version et dernier bloc, déclarés par le visiteur. Aucun texte :
-- le chemin se lit dans la version, et disparaît avec elle si elle est caviardée. Remplacent `bot_path`, jamais écrit, qui se
-- retire une version plus tard. Écrits à la création, jamais modifiés.
ALTER TABLE public.conversations
  ADD COLUMN bot_version bigint REFERENCES public.bot_versions(number),
  ADD COLUMN bot_from text CHECK (bot_from ~ '^[0-9]{1,10}\.[0-9]{1,10}\.[0-9]{1,10}\.[bwdsg]$'),
  ADD CHECK ((bot_version IS NULL) = (bot_from IS NULL));
GRANT INSERT (bot_version, bot_from) ON public.conversations TO app_rw;
GRANT SELECT (bot_version, bot_from) ON public.conversations TO app_ro;
