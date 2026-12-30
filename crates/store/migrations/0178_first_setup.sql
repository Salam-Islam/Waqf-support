-- P2-T42a (ADR 0028, F-ADMIN-6) — Première mise en route : les étapes que le propriétaire a passées, s'il a fermé le guide, et s'il
-- a appliqué un profil (« seul ou en équipe »), que les réglages ne prouvent pas. Le reste se lit dans les réglages. Étapes de `domain::first_setup::Step`.
ALTER TABLE public.service_settings
  ADD COLUMN setup_passed text[] NOT NULL DEFAULT '{}'
    CHECK (setup_passed <@ '{name,profile,languages,mailbox,form}'::text[]),
  ADD COLUMN setup_ended boolean NOT NULL DEFAULT false,
  ADD COLUMN setup_profile boolean NOT NULL DEFAULT false;
GRANT UPDATE (setup_passed, setup_ended, setup_profile) ON public.service_settings TO app_rw;
-- Un outil qui a déjà des demandes n'a plus besoin d'être guidé.
UPDATE public.service_settings SET setup_ended = true WHERE EXISTS (SELECT 1 FROM public.conversations);
