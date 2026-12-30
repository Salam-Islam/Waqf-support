-- P1-T16d — Fiche contact modifiable (SPEC F-CONTACT-1). Un nom corrigé à la main signe encore les anciens messages : il est gardé
-- pour être masqué avant l'IA (`store::ai_runs::claim`), et exporté avec la fiche. Jamais montré ailleurs.
ALTER TABLE public.contacts ADD COLUMN former_names text[] NOT NULL DEFAULT '{}';
ALTER TABLE public.contacts ADD CONSTRAINT contacts_former_names_max CHECK (cardinality(former_names) <= 10);

-- L'effacement les vide, d'où qu'il vienne, et rien ne s'y écrit ensuite.
CREATE FUNCTION public.forget_former_names() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF NEW.erased_at IS NOT NULL THEN
    NEW.former_names := '{}';
  END IF;
  RETURN NEW;
END $$;
ALTER FUNCTION public.forget_former_names() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.forget_former_names() FROM PUBLIC;
CREATE TRIGGER contacts_forget_former_names BEFORE INSERT OR UPDATE OF erased_at, former_names ON public.contacts
  FOR EACH ROW EXECUTE FUNCTION public.forget_former_names();
