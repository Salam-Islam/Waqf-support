-- P0-T8b4c1 — Ré-authentification par passkey récente (SPEC F-AUTH-3, SECURITY §3).

-- Instant de la dernière signature de passkey faite pour cette session (défi propre à la session). Valable
-- limits::REAUTH_VALIDITY (5 min) et remis à NULL par l'action sensible qui la consomme. Jamais sur une session
-- « recovery », qui n'a que l'ajout de passkey et se termine avec lui.
ALTER TABLE public.sessions ADD COLUMN reauth_at timestamptz;
ALTER TABLE public.sessions ADD CONSTRAINT sessions_reauth_full_only CHECK (kind = 'full' OR reauth_at IS NULL);

-- L'application change seulement ces trois colonnes d'une session (droits de 0007, plus reauth_at).
GRANT UPDATE (reauth_at) ON public.sessions TO app_rw;
