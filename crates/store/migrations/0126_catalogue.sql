-- P2-T33 — Catalogue des produits, plateformes et thèmes, géré à l'écran (D17), vide au départ. Une entrée ne se
-- supprime jamais : elle se retire, et les anciennes demandes gardent son code. La sorte et le code ne changent jamais.
CREATE TABLE public.catalogue_items (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  kind        text NOT NULL CHECK (kind IN ('product', 'platform', 'theme')),
  code        text NOT NULL CHECK (code ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(code) <= 40),
  label_fr    text NOT NULL CHECK (label_fr ~ '^[^[:cntrl:]]{1,60}$'),
  label_ar    text NOT NULL CHECK (label_ar ~ '^[^[:cntrl:]]{1,60}$'),
  label_en    text NOT NULL CHECK (label_en ~ '^[^[:cntrl:]]{1,60}$'),
  position    smallint NOT NULL CHECK (position BETWEEN 0 AND 999),
  retired     boolean NOT NULL DEFAULT false,
  -- Avance à chaque correction des libellés ou du rang : une page périmée est refusée.
  version     bigint NOT NULL DEFAULT 1,
  UNIQUE (kind, code)
);
ALTER TABLE public.catalogue_items OWNER TO migrator;
GRANT SELECT, INSERT ON public.catalogue_items TO app_rw;
GRANT UPDATE (label_fr, label_ar, label_en, position, retired, version) ON public.catalogue_items TO app_rw;
GRANT SELECT ON public.catalogue_items TO app_ro;
