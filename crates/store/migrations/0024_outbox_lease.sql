-- Audit du 9 déc. 2026 (G3) — Bail d'envoi distinct de la date de relance.
-- Avant : `next_attempt_at` servait aux deux. Une ligne réservée dont le travailleur n'inscrivait rien (arrêt, base
-- injoignable après l'accord du serveur SMTP) était reprise à l'expiration du bail : le même courriel pouvait repartir
-- jusqu'à cinq fois, alors qu'EMAIL §4.4 interdit tout renvoi automatique quand le résultat est inconnu.
-- `lease_until` : posé à la réservation, retiré quand une issue est inscrite (envoyé, échec, relance planifiée). Un
-- bail échu sans issue met fin à la ligne en `unknown_result` (contrôle d'« Envoyés », puis décision humaine).
-- Ajout seul, valeur NULL pour les lignes existantes : aucune ne change d'état. Droits : ceux de la table (0002).
ALTER TABLE public.outbox ADD COLUMN lease_until timestamptz;
