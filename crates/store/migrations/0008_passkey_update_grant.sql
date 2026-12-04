-- P0-T8b2a — Connexion par passkey. Après chaque connexion, l'application enregistre l'état de la passkey
-- (compteur de signatures, dans passkey_json) et son dernier usage : ni l'agent, ni l'identifiant, ni le nom.
REVOKE UPDATE ON public.agent_passkeys FROM app_rw;
GRANT UPDATE (passkey_json, last_used_at) ON public.agent_passkeys TO app_rw;
