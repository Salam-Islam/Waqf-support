-- P4-T4f — Produits du catalogue concernés par un bulletin (SPEC F-BULLETIN-1), montrés à l'équipe. Seule une entrée de
-- sorte « product » en service se choisit ; retirée depuis, elle reste là où elle était (`store::bulletins`, sous verrou).
-- Aucune donnée d'un contact.
CREATE TABLE public.bulletin_products (
  bulletin_id  uuid NOT NULL REFERENCES public.bulletins(id),
  item_id      uuid NOT NULL REFERENCES public.catalogue_items(id),
  PRIMARY KEY (bulletin_id, item_id)
);
ALTER TABLE public.bulletin_products OWNER TO migrator;
-- app_ro : aucun droit, comme les autres tables des bulletins.
GRANT SELECT, INSERT, DELETE ON public.bulletin_products TO app_rw;
