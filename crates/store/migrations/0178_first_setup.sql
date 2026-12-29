-- P2-T42a (ADR 0028, F-ADMIN-6) — Première mise en route : les étapes que le propriétaire a passées, et s'il a fermé le guide.
-- Ce qui est fait ne se garde pas : le guide le lit dans les réglages. Étapes de `domain::first_setup::Step`.
ALTER TABLE public.service_settings
  ADD COLUMN setup_passed text[] NOT NULL DEFAULT '{}'
    CHECK (setup_passed <@ '{name,profile,languages,mailbox,form}'::text[]),
  ADD COLUMN setup_ended boolean NOT NULL DEFAULT false;
GRANT UPDATE (setup_passed, setup_ended) ON public.service_settings TO app_rw;
-- Un outil qui a déjà des demandes n'a plus besoin d'être guidé.
UPDATE public.service_settings SET setup_ended = true WHERE EXISTS (SELECT 1 FROM public.conversations);
