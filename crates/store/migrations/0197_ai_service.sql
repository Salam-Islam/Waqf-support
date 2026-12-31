-- P6-T11e1 (ADR 0031) — Le service d'IA extérieur choisi par un propriétaire : une ligne au plus. Sa clé d'API n'est jamais en clair :
-- chiffrée par `store::ai_service`, liée à `id` et à `address`. Ni la version de lecture (`app_ro`) ni l'export complet ne la voient.
CREATE TABLE public.ai_service (
  singleton      boolean PRIMARY KEY DEFAULT true CHECK (singleton),
  id             uuid        NOT NULL DEFAULT gen_random_uuid(),
  -- Change à chaque enregistrement : une page périmée est refusée, et un essai ne vaut que pour les réglages essayés.
  revision       uuid        NOT NULL DEFAULT gen_random_uuid(),
  address        text        NOT NULL CHECK (address ~ '^https://[a-z0-9.-]+(/[A-Za-z0-9/_.-]*)?$' AND length(address) <= 300),
  model          text        NOT NULL CHECK (length(model) BETWEEN 1 AND 200),
  key_version    smallint    NOT NULL CHECK (key_version = 1),
  key_nonce      bytea       NOT NULL CHECK (octet_length(key_nonce) = 12),
  key_sealed     bytea       NOT NULL CHECK (octet_length(key_sealed) BETWEEN 17 AND 528),
  key_saved_at   timestamptz NOT NULL,
  tested_at      timestamptz,
  -- Essais du quart d'heure en cours.
  tries          integer     NOT NULL DEFAULT 0 CHECK (tries >= 0),
  tries_since    timestamptz,
  -- Contrat lu ; registre et analyse d'impact faits : quand, et par qui.
  contract_at    timestamptz,
  contract_by    uuid REFERENCES public.agents(id),
  register_at    timestamptz,
  register_by    uuid REFERENCES public.agents(id),
  CHECK (num_nulls(contract_at, contract_by) IN (0, 2)),
  CHECK (num_nulls(register_at, register_by) IN (0, 2))
);
ALTER TABLE public.ai_service OWNER TO migrator;
REVOKE ALL ON public.ai_service FROM PUBLIC;
GRANT SELECT, INSERT, DELETE ON public.ai_service TO app_rw;
-- Ni `id` ni `address` : une autre adresse est une autre ligne, donc sans clé, sans réussite et sans déclaration.
GRANT UPDATE (revision, model, key_version, key_nonce, key_sealed, key_saved_at, tested_at, tries, tries_since, contract_at, contract_by,
  register_at, register_by) ON public.ai_service TO app_rw;
