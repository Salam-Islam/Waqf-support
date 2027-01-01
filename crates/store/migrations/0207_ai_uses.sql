-- P6-T12 (ADR 0031 §1) — Le modèle de chaque fonction de l'IA : une ligne `fonction:choix`, relue par `domain::ai_use`. Vide : chaque
-- fonction prend le modèle du serveur. Même version que les autres réglages de l'IA (`ai_version`).
ALTER TABLE public.service_settings
  ADD COLUMN ai_uses text[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(ai_uses) <= 20 AND array_position(ai_uses, NULL) IS NULL AND array_position(ai_uses, '') IS NULL
           AND array_to_string(ai_uses, ',') ~ '^([a-z_]{1,40}:[a-z_]{1,40}(,[a-z_]{1,40}:[a-z_]{1,40})*)?$');
GRANT UPDATE (ai_uses) ON public.service_settings TO app_rw;
