-- P2-T4c1 — Demandes en retard ou bientôt en retard (SPEC F-SLA-1), règle écrite une seule fois en SQL : la liste et les
-- compteurs de l'inbox la lisent tous deux (`store::inbox`). Calculée à la lecture : un objectif changé vaut tout de suite.
--
-- Seule une demande ouverte a une échéance. Départ : le premier message reçu (daté par l'horloge de l'application), à
-- défaut l'événement d'ouverture, à défaut la création de la ligne. Première réponse : départ + objectif, tant qu'aucune
-- réponse publique n'est partie (en file, envoyée ou retenue en marche parallèle). Résolution : départ + objectif.
-- Après une résolution, les deux repartent de la réouverture (premier passage à « ouverte » après la dernière résolution). La
-- plus proche des deux : `late` dès qu'elle est atteinte (`now_us`), `soon` jusqu'à `soon_us` ; les autres demandes
-- ne sont pas rendues. `priorities`, `first_us`, `resolve_us` : objectifs de chaque priorité (µs), dans le même ordre.
-- Une seule exécution par requête, pour toutes les demandes ouvertes (mesuré : un appel par ligne coûtait 100 ms).
CREATE FUNCTION public.conversation_sla(priorities text[], first_us bigint[], resolve_us bigint[], now_us bigint,
                                        soon_us bigint)
RETURNS TABLE (conversation_id uuid, sla text)
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT d.id, CASE WHEN d.due <= 'epoch'::timestamptz + now_us * interval '1 microsecond' THEN 'late' ELSE 'soon' END
  FROM (
    SELECT c.id, LEAST(
             CASE WHEN NOT EXISTS (SELECT 1 FROM public.messages m WHERE m.conversation_id = c.id
                                   AND m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent', 'held'))
                  THEN coalesce(ro.at, o.at) + t.first_us * interval '1 microsecond' END,
             coalesce(ro.at, r.at, o.at) + t.resolve_us * interval '1 microsecond') AS due
    FROM public.conversations c
    JOIN unnest(priorities, first_us, resolve_us) AS t(priority, first_us, resolve_us) ON t.priority = c.priority::text
    CROSS JOIN LATERAL (SELECT coalesce(
        (SELECT min(m.created_at) FROM public.messages m WHERE m.conversation_id = c.id AND m.kind = 'inbound'),
        (SELECT min(e.at) FROM public.conversation_events e WHERE e.conversation_id = c.id AND e.type = 'ConversationOpened'),
        c.created_at) AS at) o
    CROSS JOIN LATERAL (SELECT max(e.at) AS at FROM public.conversation_events e
                        WHERE e.conversation_id = c.id AND e.type = 'StatusChanged' AND e.payload->>'status' = 'resolved') r
    CROSS JOIN LATERAL (SELECT min(e.at) AS at FROM public.conversation_events e
                        WHERE e.conversation_id = c.id AND e.type = 'StatusChanged' AND e.payload->>'status' = 'open'
                          AND e.at > r.at) ro
    WHERE c.status = 'open'
  ) d
  WHERE d.due <= 'epoch'::timestamptz + soon_us * interval '1 microsecond'
$$;
REVOKE EXECUTE ON FUNCTION public.conversation_sla(text[], bigint[], bigint[], bigint, bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.conversation_sla(text[], bigint[], bigint[], bigint, bigint) TO app_rw;
