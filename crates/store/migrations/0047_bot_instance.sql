-- P5-T3 (X39) — Après une restauration de la base, le bot démarre arrêté (BOT §8). `bot_live.instance` garde l'empreinte
-- de l'instance PostgreSQL qui sert la base : identifiant du système, ligne de temps (elle change après une reprise à un
-- instant passé) et identifiant interne de la base (il change après un export puis une restauration). Au démarrage,
-- l'application la compare (`store::bot_live::check_instance`) ; un écart arrête le bot avec une alerte. Une mise à
-- niveau majeure de PostgreSQL ou une bascule sur un secondaire (nouvelle ligne de temps) arrêtent aussi le bot ; un
-- instantané du disque remis en place n'est pas vu (OPERATIONS §3).
ALTER TABLE public.bot_live ADD COLUMN instance text CHECK (instance ~ '^[0-9]{1,20}/[0-9]{1,10}/[0-9]{1,10}$');
GRANT UPDATE (instance) ON public.bot_live TO app_rw;
