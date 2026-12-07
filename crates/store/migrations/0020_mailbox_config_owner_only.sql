-- Audit du 7 déc. 2026 (S3) : la configuration d'une boîte (serveurs, secret, authserv_id, dossiers, activation) ne se
-- change plus avec le rôle de l'application. Un web compromis ne peut plus créer une boîte ni rediriger sa connexion
-- vers son serveur avec le secret d'une boîte existante. Le rôle `app_rw` n'écrit que les curseurs de relève.
-- La configuration se règle avec le rôle propriétaire du schéma (OPERATIONS) ; l'administration depuis l'interface
-- (P2-T8a) accordera de nouveau ces droits, colonne par colonne, derrière une capacité `CanAdmin`.
REVOKE INSERT, UPDATE ON public.mailboxes FROM app_rw;
GRANT UPDATE (last_uid, uid_validity, junk_last_uid, junk_uid_validity) ON public.mailboxes TO app_rw;
