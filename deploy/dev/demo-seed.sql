-- Jeu de démonstration (P1-T8, décision D6) : 10 conversations inventées en FR, AR et EN pour montrer l'inbox sans boîte
-- mail branchée. Aucune donnée réelle : contacts, mosquées et adresses sont fictifs (domaines example.*, RFC 2606).
-- Refuse sans le réglage de session explicite `waqf.demo_seed=on` (posé par `just demo-seed` via PGOPTIONS : le staging
-- s'appelle aussi `waqf`, le nom seul ne suffit pas), hors d'une base nommée `waqf`, ou si des conversations existent.

DO $$
BEGIN
  IF current_setting('waqf.demo_seed', true) IS DISTINCT FROM 'on' THEN
    RAISE EXCEPTION 'demo-seed : réglage waqf.demo_seed=on absent (lancer par just demo-seed)';
  END IF;
  IF current_database() <> 'waqf' THEN
    RAISE EXCEPTION 'demo-seed : base de dev « waqf » seulement';
  END IF;
  IF EXISTS (SELECT 1 FROM conversations) THEN
    RAISE EXCEPTION 'demo-seed : des conversations existent déjà';
  END IF;
END $$;

CREATE TEMP TABLE demo (n int, name text, email text, subject text, body text, status conv_status, sensitive boolean,
                        junk boolean, mismatch boolean, suspicion text[]) ON COMMIT DROP;
INSERT INTO demo VALUES
  (1, 'Imam Youssef', 'imam.youssef@example.org', 'Horaires du vendredi décalés',
   E'Salam aleykoum,\nl''écran de la salle affiche la prière du vendredi avec 10 minutes d''avance.\nMerci de votre aide.',
   'open', false, false, false, '{}'),
  (2, 'أحمد', 'ahmad@example.net', 'لا يظهر الأذان على الشاشة',
   E'السلام عليكم،\nالشاشة في المسجد لا تعرض وقت الأذان منذ يوم أمس.\nجزاكم الله خيرا.',
   'open', false, false, false, '{}'),
  (3, 'Sarah', 'sarah@example.com', 'App notifications stopped',
   E'Hello,\nI no longer receive the prayer notifications on my phone since the last update.',
   'pending', false, false, false, '{}'),
  (4, 'Association Al-Nour (fictive)', 'bureau@example.org', 'Changement de responsable du compte de la mosquée',
   E'Bonjour,\nle président de l''association a changé. Comment transférer l''accès au compte ?',
   'open', true, false, false, '{}'),
  (5, 'Karim', 'karim@example.net', 'Merci pour l''application',
   E'Barak Allahou fikoum pour ce travail, l''application est très claire.',
   'resolved', false, false, false, '{}'),
  (6, 'Promo', 'offres@example.com', 'Gagnez un voyage !!!',
   E'Cliquez ici pour gagner.', 'spam', false, true, false, '{}'),
  (7, 'Fatima', 'fatima@example.org', 'Iqama de Isha à vérifier',
   E'Salam,\nl''iqama de Isha semble fausse depuis le changement d''heure.',
   'open', false, false, false, '{}'),
  (8, 'Support Example', 'support@example.com', 'Urgent : confirmez votre mot de passe',
   E'Votre compte sera fermé. Répondez avec votre mot de passe.',
   'open', false, false, true, '{dmarc_not_pass,display_name_impersonation}'),
  (9, 'Omar', 'omar@example.net', 'Widget on our website',
   E'Assalamu alaykum,\nhow can we add the prayer times widget to our mosque website?',
   'open', false, false, false, '{}'),
  (10, 'مريم', 'maryam@example.org', 'سؤال عن التطبيق',
   E'كيف أغير المسجد المفضل في التطبيق؟', 'pending', false, true, false, '{}');

WITH contacts_in AS (
  INSERT INTO contacts (display_name) SELECT name FROM demo ORDER BY n RETURNING id, display_name
), emails AS (
  INSERT INTO contact_emails (email, contact_id) SELECT d.email, c.id FROM demo d JOIN contacts_in c ON c.display_name = d.name
)
INSERT INTO conversations (contact_id, channel, subject, status, status_since, status_by_kind, sensitive, updated_at)
SELECT c.id, 'email', d.subject, d.status, now() - d.n * interval '37 minutes',
       CASE WHEN d.status IN ('resolved', 'spam') THEN 'system' END, d.sensitive, now() - d.n * interval '37 minutes'
FROM demo d JOIN contacts_in c ON c.display_name = d.name;

WITH m AS (
  INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
  SELECT v.id, 'inbound', v.contact_id, d.body, v.updated_at
  FROM demo d JOIN conversations v ON v.subject = d.subject
  RETURNING id, conversation_id
)
INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, suspicion, sender_mismatch,
                        category, from_junk)
SELECT m.id, sha256(convert_to('demo-key-' || m.id, 'UTF8')), sha256(convert_to('demo-raw-' || m.id, 'UTF8')),
       CASE WHEN d.mismatch THEN 'inconnu@example.net' ELSE d.email END, '{}', d.suspicion, d.mismatch,
       CASE WHEN d.status = 'spam' THEN 'spam' ELSE 'human' END, d.junk
FROM m JOIN conversations v ON v.id = m.conversation_id JOIN demo d ON d.subject = v.subject;
