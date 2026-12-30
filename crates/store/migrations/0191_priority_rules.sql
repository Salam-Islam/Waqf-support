-- P2-T23 (F-CONV-3) — Une règle des nouvelles demandes peut aussi fixer leur priorité, avec ou sans destination ; le produit
-- (choisi par la personne, ou par le bot) devient un filtre, avec la langue, le canal et l'étiquette.
ALTER TABLE public.routing_rules
  ADD COLUMN priority public.conv_priority,
  ADD COLUMN product_id uuid REFERENCES public.catalogue_items(id);
GRANT UPDATE (priority, product_id) ON public.routing_rules TO app_rw;
