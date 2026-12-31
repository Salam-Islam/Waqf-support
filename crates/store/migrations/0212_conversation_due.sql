-- P2-T56a — Échéance d'une demande, calculée une fois par demande et seulement pour les demandes demandées.
-- La règle ne change pas (P2-T4c1, migration 0090) ; elle passe de `conversation_sla` à `conversation_due`.
--
-- Pourquoi (mesuré le 31 déc. 2026, essai de charge) : `conversation_sla` calculait chaque échéance deux fois (une pour
-- le filtre, une pour l'état rendu), en trois lectures des messages, et la liste la demandait pour toutes les demandes
-- ouvertes alors qu'elle en montre 50. Ces deux appels faisaient 99 % du temps de la base sous charge.
--
-- `conversation_due` n'a volontairement ni `SET` ni `SECURITY DEFINER` : PostgreSQL ne peut fondre une fonction dans la
-- requête qui l'appelle qu'à cette condition, et c'est ce qui limite le travail aux lignes voulues. Tous les objets y sont
-- nommés avec leur schéma, et elle n'a que les droits de l'appelant.
CREATE FUNCTION public.conversation_due(priorities text[], first_us bigint[], resolve_us bigint[])
RETURNS TABLE (conversation_id uuid, status public.conv_status, due timestamptz)
LANGUAGE sql STABLE
AS $$
  SELECT c.id, c.status, LEAST(
           CASE WHEN NOT coalesce(m.answered, false) THEN coalesce(ro.at, o.at) + t.first_us * interval '1 microsecond' END,
           coalesce(ro.at, r.at, o.at) + t.resolve_us * interval '1 microsecond')
  FROM public.conversations c
  JOIN unnest(priorities, first_us, resolve_us) AS t(priority, first_us, resolve_us) ON t.priority = c.priority::text
  CROSS JOIN LATERAL (SELECT min(m.created_at) FILTER (WHERE m.kind = 'inbound') AS at,
                             bool_or(m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent', 'held')) AS answered
                      FROM public.messages m WHERE m.conversation_id = c.id) m
  CROSS JOIN LATERAL (SELECT coalesce(m.at,
      (SELECT min(e.at) FROM public.conversation_events e WHERE e.conversation_id = c.id AND e.type = 'ConversationOpened'),
      c.created_at) AS at) o
  CROSS JOIN LATERAL (SELECT max(e.at) AS at FROM public.conversation_events e
                      WHERE e.conversation_id = c.id AND e.type = 'StatusChanged' AND e.payload->>'status' = 'resolved') r
  CROSS JOIN LATERAL (SELECT min(e.at) AS at FROM public.conversation_events e
                      WHERE e.conversation_id = c.id AND e.type = 'StatusChanged' AND e.payload->>'status' = 'open'
                        AND e.at > r.at) ro
$$;
REVOKE EXECUTE ON FUNCTION public.conversation_due(text[], bigint[], bigint[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.conversation_due(text[], bigint[], bigint[]) TO app_rw;

-- Mêmes paramètres et mêmes lignes qu'avant : la version précédente de l'application s'en sert toujours.
CREATE OR REPLACE FUNCTION public.conversation_sla(priorities text[], first_us bigint[], resolve_us bigint[], now_us bigint,
                                                   soon_us bigint)
RETURNS TABLE (conversation_id uuid, sla text)
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT d.conversation_id, CASE WHEN d.due <= 'epoch'::timestamptz + now_us * interval '1 microsecond' THEN 'late' ELSE 'soon' END
  FROM public.conversation_due(priorities, first_us, resolve_us) d
  WHERE d.status = 'open' AND d.due <= 'epoch'::timestamptz + soon_us * interval '1 microsecond'
$$;
