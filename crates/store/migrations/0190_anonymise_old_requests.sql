-- P2-T8b5 — Rendre anonymes les demandes d'une personne dont tout est fini depuis longtemps (SPEC F-GDPR-1). Une option, éteinte
-- partout au départ, installations existantes comprises (choix du propriétaire, 30 déc. 2026) : 0, jamais. Réglée avec les durées de
-- conservation (`lasting_version`). Bornes de `domain::service_settings::ANONYMISE`.
ALTER TABLE public.service_settings
  ADD COLUMN anonymise_months integer NOT NULL DEFAULT 0
    CHECK (anonymise_months = 0 OR anonymise_months BETWEEN 6 AND 120);
GRANT UPDATE (anonymise_months) ON public.service_settings TO app_rw;

-- Tout est-il fini pour cette personne depuis `p_before` ? `erase_contact` (0095) vide ses demandes et chaque message qu'elle a
-- écrit, même chez quelqu'un d'autre : toutes ces demandes comptent. Une fiche rangée (0187) compte avec la sienne, jamais seule.
-- Dans le doute, faux : rien ne se défait. Relue sous verrou avant d'anonymiser (`store::anonymise`).
CREATE FUNCTION public.aged_contact(p_contact uuid, p_before timestamptz) RETURNS boolean LANGUAGE sql STABLE COST 10000
  SET search_path = pg_catalog, pg_temp AS $$
  WITH same AS MATERIALIZED (
    SELECT c.id FROM public.contacts c WHERE c.id = p_contact OR c.merged_into = p_contact
  ), requests AS MATERIALIZED (
    SELECT v.id FROM public.conversations v WHERE v.contact_id = p_contact
    UNION
    SELECT m.conversation_id FROM public.messages m WHERE m.author_contact_id IN (SELECT s.id FROM same s)
  ), addresses AS MATERIALIZED (
    -- Les siennes, et celles qu'annoncent ses messages, même portées par une autre fiche : elle peut être la même personne.
    SELECT email AS address FROM public.contact_emails WHERE contact_id = p_contact
    UNION
    SELECT k.unverified_email FROM public.contacts k WHERE k.id IN (SELECT s.id FROM same s) AND k.unverified_email IS NOT NULL
    UNION
    SELECT e.from_address FROM public.messages m JOIN public.email_meta e ON e.message_id_pk = m.id
     WHERE m.author_contact_id IN (SELECT s.id FROM same s) AND e.from_address::text LIKE '%@%'
  ), watched AS (
    SELECT r.id FROM requests r
    UNION
    -- La même adresse sur une autre fiche (email sans preuve DMARC, formulaire) : la personne écrit encore.
    SELECT m.conversation_id FROM addresses a JOIN public.email_meta e ON e.from_address OPERATOR(public.=) a.address
      JOIN public.messages m ON m.id = e.message_id_pk
    UNION
    SELECT v.id FROM addresses a JOIN public.contacts k ON k.unverified_email OPERATOR(public.=) a.address
      JOIN public.conversations v ON v.contact_id = k.id
    UNION
    SELECT v.id FROM addresses a JOIN public.contact_emails k ON k.email OPERATOR(public.=) a.address
      JOIN public.conversations v ON v.contact_id = k.contact_id
    UNION
    -- Quelqu'un d'autre a écrit dans ses demandes : ses messages partiraient avec elles. Il doit avoir fini aussi.
    SELECT v.id FROM requests r JOIN public.messages m ON m.conversation_id = r.id
      JOIN public.contacts k ON k.id = m.author_contact_id
      JOIN public.conversations v ON v.contact_id = coalesce(k.merged_into, k.id)
     WHERE k.erased_at IS NULL
  )
  -- Jamais moins de six mois, même si l'application se trompe de date.
  SELECT p_before <= now() - interval '182 days'
     AND EXISTS (SELECT 1 FROM public.contacts c WHERE c.id = p_contact AND c.erased_at IS NULL AND c.merged_into IS NULL)
     AND EXISTS (SELECT 1 FROM requests)
     -- Une demande ouverte, ou finie depuis peu, ou où quelqu'un a écrit depuis.
     AND NOT EXISTS (SELECT 1 FROM watched w JOIN public.conversations v ON v.id = w.id
                      WHERE v.status NOT IN ('resolved', 'closed', 'spam') OR v.status_since >= p_before
                         OR EXISTS (SELECT 1 FROM public.messages m WHERE m.conversation_id = v.id AND m.created_at >= p_before))
     -- Un brouillon récent de l'équipe, ou la réponse groupée d'un bulletin encore à envoyer.
     AND NOT EXISTS (SELECT 1 FROM requests r JOIN public.drafts d ON d.conversation_id = r.id
                      WHERE d.body IS NOT NULL AND d.updated_at >= p_before)
     AND NOT EXISTS (SELECT 1 FROM requests r JOIN public.bulletin_waiting b ON b.id = r.id WHERE b.ready)
     -- Un envoi pas parti (l'accusé et la copie s'annulent, comme pour un effacement).
     AND NOT EXISTS (SELECT 1 FROM requests r JOIN public.messages m ON m.conversation_id = r.id
                      JOIN public.outbox o ON o.message_id = m.id
                      WHERE o.kind NOT IN ('ack_email', 'sent_copy')
                        AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL)
     -- Un email d'elle refusé ou en double depuis peu : son brut partirait aussi.
     AND NOT EXISTS (SELECT 1 FROM addresses a
                      JOIN public.inbound_outcomes o ON o.sender_sha256 = sha256(convert_to(lower(a.address::text), 'UTF8'))
                      JOIN public.inbound_emails i ON i.id = o.inbound_id WHERE i.received_at >= p_before)
     -- Une idée d'elle encore gardée dans une liste du bot : elle a sa propre durée, et partirait avec la fiche (0147).
     AND NOT EXISTS (SELECT 1 FROM public.bot_list_entries e JOIN requests r ON r.id = e.conversation_id)
     AND NOT EXISTS (SELECT 1 FROM public.bot_list_answers l JOIN addresses a ON lower(l.value) = lower(a.address::text)
                      WHERE l.is_email)
$$;
ALTER FUNCTION public.aged_contact(uuid, timestamptz) OWNER TO migrator;
REVOKE ALL ON FUNCTION public.aged_contact(uuid, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.aged_contact(uuid, timestamptz) TO app_rw;
