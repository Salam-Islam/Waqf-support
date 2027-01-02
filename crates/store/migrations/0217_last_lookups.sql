-- P2-T56e — Dernières lectures qui relisaient une table entière. Mesures : docs/TESTING.md §8.
-- L'application tourne pendant la migration : les tables sont prises dans l'ordre où elle les écrit (`inbound_emails` avant `mailboxes`,
-- `conversation_tags` et `tracking_tokens` avant `outbox`), et la reprise, seule étape longue, vient quand tous les verrous sont tenus.

-- Dernier email reçu d'une boîte (page des boîtes mail), et rapprochement du registre (`reconcile::registry_gaps`).
CREATE INDEX inbound_emails_mailbox_received ON public.inbound_emails (mailbox_id, received_at);

-- Demandes qui portent une étiquette (`tags::merge_counts`, `tags::merge`) : la clé commence par la demande.
CREATE INDEX conversation_tags_tag ON public.conversation_tags (tag_id);

-- Liens de suivi à effacer (`access_purge`) : révoqués, ou échus.
CREATE INDEX tracking_tokens_revoked ON public.tracking_tokens (revoked_at) WHERE revoked_at IS NOT NULL;
CREATE INDEX tracking_tokens_expires ON public.tracking_tokens (expires_at);

-- Réponses retenues par la marche parallèle (`gap_board`).
CREATE INDEX outbox_held ON public.outbox (held_at) WHERE kind = 'send_email' AND held_at IS NOT NULL;

-- Dernière réponse partie de chaque boîte (page des boîtes mail), tenue à jour au moment du départ : la chercher joignait tous
-- les envois, tous les messages et toutes les demandes. Table à part, car la relève tient la ligne de sa boîte pendant un lot :
-- un envoi ne doit jamais l'attendre.
CREATE TABLE public.mailbox_last_sent (
  mailbox_id uuid PRIMARY KEY REFERENCES public.mailboxes(id),
  sent_at    timestamptz NOT NULL
);
ALTER TABLE public.mailbox_last_sent OWNER TO migrator;
-- Écrite par le seul déclencheur, sous le rôle de l'appelant (pas de `SECURITY DEFINER`, garde de la migration 0027).
GRANT SELECT, INSERT, UPDATE (sent_at) ON public.mailbox_last_sent TO app_rw;
GRANT SELECT ON public.mailbox_last_sent TO app_ro;

CREATE FUNCTION public.mailbox_note_sent() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  INSERT INTO public.mailbox_last_sent AS l (mailbox_id, sent_at)
  SELECT c.mailbox_id, NEW.sent_at FROM public.messages m JOIN public.conversations c ON c.id = m.conversation_id
  WHERE m.id = NEW.message_id AND c.mailbox_id IS NOT NULL
  ON CONFLICT (mailbox_id) DO UPDATE SET sent_at = greatest(l.sent_at, EXCLUDED.sent_at);
  RETURN NULL;
END
$$;
ALTER FUNCTION public.mailbox_note_sent() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.mailbox_note_sent() FROM PUBLIC;
-- Avant la reprise ci-dessous : il verrouille `outbox`, aucun départ ne se glisse entre les deux.
CREATE TRIGGER mailbox_note_sent AFTER UPDATE OF sent_at ON public.outbox
  FOR EACH ROW WHEN (NEW.kind = 'send_email' AND NEW.sent_at IS NOT NULL AND OLD.sent_at IS NULL)
  EXECUTE FUNCTION public.mailbox_note_sent();
INSERT INTO public.mailbox_last_sent (mailbox_id, sent_at)
SELECT c.mailbox_id, max(o.sent_at)
FROM public.outbox o JOIN public.messages m ON m.id = o.message_id JOIN public.conversations c ON c.id = m.conversation_id
WHERE o.kind = 'send_email' AND o.sent_at IS NOT NULL AND c.mailbox_id IS NOT NULL GROUP BY c.mailbox_id;
