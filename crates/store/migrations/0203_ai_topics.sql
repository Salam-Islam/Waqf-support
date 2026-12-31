-- P6-T10 (ADR 0014 §3) — Sujets réservés par l'organisation : l'IA n'y répond jamais. Une ligne par sujet, `nom : mot, mot`, relue par
-- `domain::ai_topics`. Ils s'ajoutent aux gardes du code, qu'aucun réglage n'éteint.
ALTER TABLE public.service_settings
  ADD COLUMN ai_topics_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN ai_topics text[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(ai_topics) <= 20 AND array_position(ai_topics, NULL) IS NULL AND array_to_string(ai_topics, '') !~ '[\n\r]');
GRANT UPDATE (ai_topics_version, ai_topics) ON public.service_settings TO app_rw;

-- Une raison de plus (AI §4, V13).
ALTER TABLE public.ai_runs DROP CONSTRAINT ai_runs_reason_check, ADD CONSTRAINT ai_runs_reason_check
  CHECK (reason IN ('prayer_time', 'religious', 'mosque_account', 'topic', 'not_covered', 'unclear', 'unreadable', 'refused', 'budget',
                    'unavailable', 'interrupted'));
ALTER TABLE public.ai_sandbox DROP CONSTRAINT ai_sandbox_reason_check, ADD CONSTRAINT ai_sandbox_reason_check
  CHECK (reason IN ('prayer_time', 'religious', 'mosque_account', 'topic', 'not_covered', 'unclear', 'unreadable', 'refused', 'budget',
                    'unavailable', 'interrupted'));
