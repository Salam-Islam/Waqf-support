-- P0-T8b3a — Codes de récupération (SPEC F-AUTH-3, AC-AUTH-4 ; SECURITY §3).

-- Date d'émission de la série (régénérer remplace toute la série).
ALTER TABLE public.agent_recovery_codes ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();

-- L'application ne change d'un code que sa date d'usage : ni l'agent, ni l'empreinte.
REVOKE UPDATE ON public.agent_recovery_codes FROM app_rw;
GRANT UPDATE (used_at) ON public.agent_recovery_codes TO app_rw;

-- Une session « recovery » (ouverte par un code) ne sert qu'à ajouter une passkey et ne dure jamais plus de 15 min
-- (limits::RECOVERY_SESSION_VALIDITY). L'application ne peut pas changer le genre d'une session (droits de 0007).
ALTER TABLE public.sessions ADD COLUMN kind text NOT NULL DEFAULT 'full' CHECK (kind IN ('full', 'recovery'));
ALTER TABLE public.sessions ADD CONSTRAINT sessions_recovery_lifetime
  CHECK (kind = 'full' OR expires_at <= created_at + interval '15 minutes');
