-- P1-T5 — File des emails stockés à traiter (audit du 22 déc. 2026). Le registre `inbound_emails` est immuable : pour
-- savoir ce qui attend, il fallait comparer tout l'historique à `inbound_outcomes`, toutes les 5 s (environ 0,2 à 0,3 s
-- à 200 000 emails). Cette table ne contient que ce qui attend : une ligne entre avec celle du registre, sort avec
-- l'issue ou la purge, dans la même transaction. Le registre reste la vérité ; la file se reconstruit de lui.
--
-- Des déclencheurs la tiennent, pas le code : la version précédente de l'application (retour arrière de `deploy.sh`) et
-- les gestes à la main (rejeu d'OPERATIONS §3) la gardent juste sans la connaître. Ils tournent avec les droits de
-- l'appelant (pas de `SECURITY DEFINER`). Aucune donnée personnelle : un identifiant, une boîte, une date.
-- La pose des déclencheurs verrouille trois tables de la réception : tenue ailleurs plus de 2 s, la migration échoue sans
-- rien changer et se rejoue, au lieu de bloquer derrière elle la relève et le traitement.
SET LOCAL lock_timeout = '2s';

CREATE TABLE public.inbound_queue (
  inbound_id   uuid PRIMARY KEY REFERENCES public.inbound_emails(id) ON DELETE CASCADE,
  -- Copies du registre, qui ne change jamais : la file se lit sans lui, dans l'ordre d'arrivée.
  mailbox_id   uuid NOT NULL REFERENCES public.mailboxes(id),
  received_at  timestamptz NOT NULL
);
ALTER TABLE public.inbound_queue OWNER TO migrator;
CREATE INDEX ON public.inbound_queue (received_at, inbound_id);
GRANT SELECT, INSERT, DELETE ON public.inbound_queue TO app_rw;

CREATE FUNCTION public.inbound_queue_enter() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  INSERT INTO public.inbound_queue (inbound_id, mailbox_id, received_at) VALUES (NEW.id, NEW.mailbox_id, NEW.received_at);
  RETURN NULL;
END $$;
CREATE FUNCTION public.inbound_queue_leave() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  DELETE FROM public.inbound_queue WHERE inbound_id = NEW.inbound_id;
  RETURN NULL;
END $$;
-- Rejeu : l'issue supprimée par `migrator` remet l'email en file, sauf si son brut est purgé. Une purge en cours ne se voit
-- pas d'ici : le geste (OPERATIONS §3) verrouille d'abord la ligne du registre, que toute purge tient par sa clé étrangère.
-- Pas de verrou ici : il viendrait après celui de l'issue, à l'inverse de l'effacement d'un contact (registre puis issue).
CREATE FUNCTION public.inbound_queue_return() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  INSERT INTO public.inbound_queue (inbound_id, mailbox_id, received_at)
    SELECT i.id, i.mailbox_id, i.received_at FROM public.inbound_emails i
     WHERE i.id = OLD.inbound_id AND i.status = 'stored'
       AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id);
  RETURN NULL;
END $$;
ALTER FUNCTION public.inbound_queue_enter() OWNER TO migrator;
ALTER FUNCTION public.inbound_queue_leave() OWNER TO migrator;
ALTER FUNCTION public.inbound_queue_return() OWNER TO migrator;
REVOKE ALL ON FUNCTION public.inbound_queue_enter(), public.inbound_queue_leave(), public.inbound_queue_return() FROM PUBLIC;

-- Les déclencheurs d'abord : ils verrouillent l'écriture des trois tables jusqu'à la fin de la migration, donc aucun
-- email n'arrive ni ne sort entre la pose et la reprise.
CREATE TRIGGER inbound_emails_queue AFTER INSERT ON public.inbound_emails
  FOR EACH ROW WHEN (NEW.status = 'stored') EXECUTE FUNCTION public.inbound_queue_enter();
CREATE TRIGGER inbound_outcomes_queue AFTER INSERT ON public.inbound_outcomes
  FOR EACH ROW EXECUTE FUNCTION public.inbound_queue_leave();
CREATE TRIGGER inbound_purges_queue AFTER INSERT ON public.inbound_purges
  FOR EACH ROW EXECUTE FUNCTION public.inbound_queue_leave();
CREATE TRIGGER inbound_outcomes_replay AFTER DELETE ON public.inbound_outcomes
  FOR EACH ROW EXECUTE FUNCTION public.inbound_queue_return();
INSERT INTO public.inbound_queue (inbound_id, mailbox_id, received_at)
  SELECT i.id, i.mailbox_id, i.received_at FROM public.inbound_emails i
   WHERE i.status = 'stored'
     AND NOT EXISTS (SELECT 1 FROM public.inbound_outcomes o WHERE o.inbound_id = i.id)
     AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id);
