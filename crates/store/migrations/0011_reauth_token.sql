-- Relecture de sécurité de P0, H1 — Jeton de ré-authentification à usage unique (SECURITY §3).

-- Empreinte SHA-256 du jeton remis à la seule page qui a fait la cérémonie, liée à l'action visée (séparation de
-- domaine dans l'empreinte). Toujours posée avec reauth_at, et remise à NULL avec lui quand l'action la consomme.
ALTER TABLE public.sessions ADD COLUMN reauth_token_hash bytea CHECK (octet_length(reauth_token_hash) = 32);
ALTER TABLE public.sessions ADD CONSTRAINT sessions_reauth_token_with_time
  CHECK ((reauth_at IS NULL) = (reauth_token_hash IS NULL));

GRANT UPDATE (reauth_token_hash) ON public.sessions TO app_rw;
