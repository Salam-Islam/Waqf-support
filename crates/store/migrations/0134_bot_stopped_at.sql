-- P5-T3c (V4) : dernier arrêt du bot par ce compte. Un deuxième en moins de 24 heures exige sa clé d'accès.
ALTER TABLE public.agents ADD COLUMN bot_stopped_at timestamptz;
