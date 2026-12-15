-- Jeu de volume (P2-T20) : une année d'activité inventée, pour mesurer la vitesse des écrans sur une base qui a la
-- taille du service et non celle d'une démonstration. Aucune donnée réelle : tout est fabriqué par `generate_series`,
-- adresses en example.net (RFC 2606). Joué par `crates/web/tests/speed_budget.rs` sur une base jetable.
--
-- Deux réglages de session, obligatoires : `waqf.volume` (nombre de demandes) et `waqf.volume_now` (l'instant du test,
-- en secondes depuis l'epoch : rien ne dépend de l'horloge de la base). Par demande : trois messages (reçu, réponse
-- envoyée, reçu) ; un contact pour trois demandes ; sur 100 demandes, 5 ouvertes, 2 en attente, 1 reportée, 3 spam,
-- 89 résolues ; une demande sur trois porte une étiquette. Deux demandes ouvertes sur cinq n'ont que deux messages :
-- elles finissent par la réponse de l'agent et n'attendent donc pas de réponse. La demande n° 1 est une longue
-- discussion (300 messages).
--
-- Ce que ce jeu ne contient pas : HTML, pièces jointes, notes internes, plusieurs adresses par contact, longues citations.

INSERT INTO agents (id, email, display_name, role)
SELECT ('00000000-0000-7000-8000-0000000000' || lpad(to_hex(g), 2, '0'))::uuid, 'agent' || g || '@example.net',
       'Agent ' || g, 'agent'
FROM generate_series(1, 6) g;

INSERT INTO tags (id, slug, label, color)
SELECT ('00000000-0000-7000-8001-0000000000' || lpad(to_hex(g), 2, '0'))::uuid, 'sujet-' || g,
       jsonb_build_object('fr', 'Sujet ' || g, 'ar', 'موضوع ' || g, 'en', 'Topic ' || g), '#336699'
FROM generate_series(1, 20) g;

INSERT INTO contacts (id, display_name)
SELECT ('00000000-0000-7000-8002-' || lpad(to_hex(g), 12, '0'))::uuid, 'Contact ' || g
FROM generate_series(0, current_setting('waqf.volume')::int / 3) g;

INSERT INTO contact_emails (email, contact_id, status)
SELECT 'contact' || g || '@example.net', ('00000000-0000-7000-8002-' || lpad(to_hex(g), 12, '0'))::uuid, 'verified'
FROM generate_series(0, current_setting('waqf.volume')::int / 3) g;

-- Une demande toutes les 15 minutes en remontant le temps (≈ 3 000 par mois) ; la n° 1 est la plus récente.
INSERT INTO conversations (id, number, contact_id, channel, subject, status, status_since, snoozed_until, status_by_kind,
                           priority, assignee_id, created_at, updated_at)
SELECT ('00000000-0000-7000-8003-' || lpad(to_hex(g), 12, '0'))::uuid, g,
       ('00000000-0000-7000-8002-' || lpad(to_hex(g % (current_setting('waqf.volume')::int / 3 + 1)), 12, '0'))::uuid,
       'email', 'Demande inventée numéro ' || g || ' : l''écran de la salle de prière', s.status::conv_status, t.at,
       CASE WHEN s.status = 'snoozed' THEN t.at + interval '2 days' END,
       CASE WHEN s.status IN ('resolved', 'spam') THEN 'system' END,
       (CASE WHEN g % 40 = 0 THEN 'high' ELSE 'normal' END)::conv_priority,
       CASE WHEN g % 2 = 0 THEN ('00000000-0000-7000-8000-0000000000' || lpad(to_hex(g % 6 + 1), 2, '0'))::uuid END,
       t.at - interval '1 hour', t.at
FROM generate_series(1, current_setting('waqf.volume')::int) g,
     LATERAL (SELECT to_timestamp(current_setting('waqf.volume_now')::bigint) - g * interval '15 minutes' AS at) t,
     LATERAL (SELECT CASE WHEN g % 100 < 5 THEN 'open' WHEN g % 100 < 7 THEN 'pending' WHEN g % 100 < 8 THEN 'snoozed'
                          WHEN g % 100 < 11 THEN 'spam' ELSE 'resolved' END AS status) s;

SELECT setval('conversation_number_seq', current_setting('waqf.volume')::int);

INSERT INTO conversation_tags (conversation_id, tag_id)
SELECT ('00000000-0000-7000-8003-' || lpad(to_hex(g), 12, '0'))::uuid,
       ('00000000-0000-7000-8001-0000000000' || lpad(to_hex(g % 20 + 1), 2, '0'))::uuid
FROM generate_series(1, current_setting('waqf.volume')::int) g WHERE g % 3 = 0;

-- Trois messages par demande (deux pour les n° en …02 et …04, ouvertes) ; la demande n° 1 en a 300. Le deuxième de
-- chaque trio est la réponse d'un agent.
INSERT INTO messages (id, conversation_id, kind, author_agent_id, author_contact_id, body_text, body_new_text, delivery,
                      created_at)
SELECT ('00000000-0000-7000-8004-' || lpad(to_hex(c.number * 1000 + k), 12, '0'))::uuid, c.id,
       (CASE WHEN k % 3 = 2 THEN 'public_reply' ELSE 'inbound' END)::message_kind,
       CASE WHEN k % 3 = 2 THEN '00000000-0000-7000-8000-000000000001'::uuid END,
       CASE WHEN k % 3 <> 2 THEN c.contact_id END,
       repeat('Salam, l''écran de la salle affiche un horaire décalé depuis hier. ', 12),
       'Salam, l''écran de la salle affiche un horaire décalé depuis hier. Message ' || k,
       (CASE WHEN k % 3 = 2 THEN 'sent' ELSE 'none' END)::message_delivery,
       c.created_at + k * interval '1 minute'
FROM conversations c, LATERAL generate_series(1, CASE WHEN c.number = 1 THEN 300 WHEN c.number % 100 IN (2, 4) THEN 2 ELSE 3 END) k;

INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
SELECT m.id, sha256(convert_to('volume-key-' || m.id, 'UTF8')), sha256(convert_to('volume-raw-' || m.id, 'UTF8')),
       'contact@example.net', '{}', 'human'
FROM messages m WHERE m.kind = 'inbound';

INSERT INTO outbox (kind, idempotency_key, payload, sent_at, message_id)
SELECT 'send_email', 'send_email:' || m.id, '{}', m.created_at, m.id
FROM messages m WHERE m.kind = 'public_reply';

-- En service, l'autovacuum tient ces statistiques à jour ; ici il n'a pas eu le temps de passer.
ANALYZE;
