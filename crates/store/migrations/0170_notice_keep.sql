-- P2-T40a (ADR 0028) — Heures au bout desquelles un avis de demande pas encore parti est abandonné, réglées par l'organisation.
-- Bornes et valeur de départ de `domain::service_settings::Reminders` ; 0 : jamais. Même version que les autres rappels.
ALTER TABLE public.service_settings
  ADD COLUMN notice_keep_hours integer NOT NULL DEFAULT 0
    CHECK (notice_keep_hours = 0 OR notice_keep_hours BETWEEN 24 AND 8760);
GRANT UPDATE (notice_keep_hours) ON public.service_settings TO app_rw;

-- Un avis de demande dit-il encore vrai à l'agent `reader` ? Règle écrite une seule fois, relue avant chaque envoi
-- (`store::notices`) : gardé sans limite, un avis ne doit pas partir pour une demande déjà traitée. Mention : pas encore lue.
-- Assignation : il a toujours la demande, qui reste à traiter. Délai proche : de plus, ouverte et sans réponse partie (une
-- réponse en file peut encore échouer). Réponse en échec : la demande reste à traiter et aucune réponse
-- n'a suivi celle qui n'est pas partie.
CREATE FUNCTION public.request_notice_useful(template text, reader uuid, request bigint) RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT EXISTS (
    SELECT 1 FROM public.conversations c WHERE c.number = request AND CASE template
      WHEN 'conversation_mentioned' THEN EXISTS (SELECT 1 FROM public.note_mentions n
        WHERE n.conversation_id = c.id AND n.agent_id = reader AND n.seen_at IS NULL)
      WHEN 'conversation_assigned' THEN c.assignee_id = reader AND c.status NOT IN ('resolved', 'closed', 'spam')
      WHEN 'conversation_sla_warning' THEN c.assignee_id = reader AND c.status = 'open'
        AND NOT EXISTS (SELECT 1 FROM public.messages m
          WHERE m.conversation_id = c.id AND m.kind = 'public_reply' AND m.delivery IN ('sent', 'held'))
      WHEN 'conversation_reply_failed' THEN c.status NOT IN ('resolved', 'closed', 'spam')
        AND EXISTS (SELECT 1 FROM public.messages m
          WHERE m.conversation_id = c.id AND m.kind = 'public_reply' AND m.delivery = 'failed'
            AND NOT EXISTS (SELECT 1 FROM public.messages l WHERE l.conversation_id = c.id AND l.kind = 'public_reply'
              AND l.delivery IN ('queued', 'sent', 'held') AND (l.created_at, l.id) > (m.created_at, m.id)))
      ELSE false END)
$$;
REVOKE EXECUTE ON FUNCTION public.request_notice_useful(text, uuid, bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.request_notice_useful(text, uuid, bigint) TO app_rw;

-- Les demandes d'une liste du résumé (`mentioned`, `assigned`, `sla_warning`, `reply_failed`) qui servent encore à `reader`, au moment d'envoyer.
CREATE FUNCTION public.digest_requests(payload jsonb, reader uuid, list text) RETURNS bigint[]
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT ARRAY(SELECT n::bigint FROM (SELECT jsonb_path_query(payload -> list, '$[*]') #>> '{}' AS n) t
    WHERE CASE WHEN n ~ '^[0-9]{1,18}$' THEN public.request_notice_useful('conversation_' || list, reader, n::bigint) ELSE false END
    ORDER BY n::bigint)
$$;

-- Un avis en file (demande ou résumé) sert-il encore ? Une réponse en échec part toujours seule : l'agent doit le savoir.
CREATE FUNCTION public.notice_still_useful(payload jsonb, reader uuid) RETURNS boolean
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT CASE
    WHEN payload ->> 'template' = 'conversation_reply_failed' THEN true
    WHEN payload ->> 'template' = 'conversation_digest' THEN coalesce(payload ->> 'more' = 'true', false)
      OR cardinality(public.digest_requests(payload, reader, 'mentioned')) > 0
      OR cardinality(public.digest_requests(payload, reader, 'assigned')) > 0
      OR cardinality(public.digest_requests(payload, reader, 'sla_warning')) > 0
      OR cardinality(public.digest_requests(payload, reader, 'reply_failed')) > 0
    WHEN payload ->> 'conversation' ~ '^[0-9]{1,18}$'
      THEN public.request_notice_useful(payload ->> 'template', reader, (payload ->> 'conversation')::bigint)
    ELSE false END
$$;
REVOKE EXECUTE ON FUNCTION public.digest_requests(jsonb, uuid, text), public.notice_still_useful(jsonb, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.digest_requests(jsonb, uuid, text), public.notice_still_useful(jsonb, uuid) TO app_rw;
