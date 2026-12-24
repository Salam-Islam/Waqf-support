-- P2-T12f1 (F-NOTIF-2) — avis de demande qu'un agent refuse de recevoir par email. On garde les refus : un nouveau type
-- d'avis est reçu par défaut. La base n'admet que les avis réglables (`domain::notice::Notice::ABOUT_CONVERSATION`) :
-- une alerte de sécurité ne peut pas y être rangée. `app_rw` écrit déjà toute la ligne d'`agents` (0001) : aucun droit
-- de plus.
ALTER TABLE public.agents ADD COLUMN muted_notices text[] NOT NULL DEFAULT '{}'
  CONSTRAINT agents_muted_notices_known CHECK (cardinality(muted_notices) <= 4 AND muted_notices <@ ARRAY[
    'conversation_mentioned', 'conversation_assigned', 'conversation_reply_failed', 'conversation_sla_warning']);
