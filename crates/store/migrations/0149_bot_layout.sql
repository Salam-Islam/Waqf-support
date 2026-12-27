-- P5-T7 — Blocs déplacés à la main dans le dessin du bot (BOT §16 et §17, ADR 0019 §3). Hors du contenu : ni dans l'empreinte signée, ni
-- dans l'historique des gestes. `x` et `y` : l'écart avec la place calculée, en pixels, dans le sens de lecture (en arabe, `x` va vers la
-- gauche). Sans ligne : la place calculée. Le numéro d'un bloc ne sert jamais deux fois, sauf import, qui vide la table.
CREATE TABLE public.bot_layout (
  block bigint PRIMARY KEY CHECK (block BETWEEN 1 AND 4294967295),
  x     integer NOT NULL CHECK (x BETWEEN -20000 AND 20000),
  y     integer NOT NULL CHECK (y BETWEEN -20000 AND 20000),
  CHECK (x <> 0 OR y <> 0)
);
ALTER TABLE public.bot_layout OWNER TO migrator;
GRANT SELECT, INSERT, DELETE, UPDATE (x, y) ON public.bot_layout TO app_rw;
