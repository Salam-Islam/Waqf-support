-- P2-T56d — Index des lectures que les tâches de fond répètent toute la journée, et du rapport par agent.
-- Ces lectures rendent peu de lignes mais relisaient des tables qui ne font que grandir. Mesures : docs/TESTING.md §8.

-- Première annonce partie (toutes les 5 s, `notices::ages`).
CREATE INDEX outbox_notices_sent ON public.outbox (sent_at) WHERE kind = 'notify_agent' AND sent_at IS NOT NULL;

-- Lignes refusées ou au résultat inconnu : boîtes au mot de passe refusé (`send::refusals`, plusieurs fois toutes les 5 s) et
-- contrôles dus (`send::unsettled`, chaque minute).
CREATE INDEX outbox_send_errors ON public.outbox (send_error) WHERE sent_at IS NULL AND send_error IS NOT NULL;

-- Images et PDF sans copie (toutes les 15 s, `attachments::pending_images`). Le type en tête : un fichier d'une autre sorte
-- n'a jamais de copie et reste « pending ».
CREATE INDEX attachments_copy_pending ON public.attachments (sniffed_mime, message_id, id)
  WHERE scan = 'pending' AND purged_at IS NULL;

-- Réponses parties par semaine (`report::replies`).
CREATE INDEX conversation_events_replies_sent ON public.conversation_events (at) WHERE type = 'PublicReplySent';
