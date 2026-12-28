-- P5-T8a — Chiffres anonymes du bot (SPEC F-BOT-10, AC-BOT-8, BOT §11) : combien de fois un écran a été vu, et comment il a été quitté,
-- par jour (UTC). Aucune heure, adresse, demande, personne ni texte : ajouter une colonne ici demande de revoir la politique de confidentialité.
-- Le numéro d'un bloc ne sert jamais deux fois : il suffit à le retrouver, même déplacé ou renommé.
-- Plafond d'un compteur par jour et durée : `domain::limits`.
CREATE TABLE public.bot_stats_daily (
  day     date NOT NULL,
  version bigint NOT NULL REFERENCES public.bot_versions(number),
  lang    text NOT NULL CHECK (lang ~ '^[a-z]{2,3}$'),
  channel text NOT NULL CHECK (channel IN ('site', 'app')),
  block   bigint NOT NULL CHECK (block BETWEEN 1 AND 4294967295),
  event   text NOT NULL CHECK (event IN ('shown', 'next', 'solved', 'team', 'listed')),
  count   integer NOT NULL CHECK (count > 0),
  PRIMARY KEY (day, version, lang, channel, block, event)
);
ALTER TABLE public.bot_stats_daily OWNER TO migrator;
-- app_ro : aucun droit tant qu'aucun écran ne les lit.
GRANT SELECT, INSERT, DELETE, UPDATE (count) ON public.bot_stats_daily TO app_rw;
