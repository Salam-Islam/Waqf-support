-- P5-T3c (G6, AC-BOT-7) : dernier événement qui bloque pendant 24 heures les gestes du bot à clé d'accès : création du
-- compte (valeur par défaut), clé d'accès ajoutée, code de secours utilisé, rôle changé, droit en plus coché. Une seule
-- date sur le compte : les lignes d'origine peuvent disparaître (codes renouvelés, clé retirée, droit décoché). Les
-- comptes existants reçoivent l'heure de la migration : bloqués 24 heures, sans effet tant que le bot n'est pas en ligne.
ALTER TABLE public.agents ADD COLUMN security_changed_at timestamptz NOT NULL DEFAULT now();
