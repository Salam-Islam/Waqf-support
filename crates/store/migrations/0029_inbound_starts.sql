-- P1-T18c — Débuts de traitement d'un email stocké (EMAIL §2, étape 3). Le traitement inscrit ici chaque début AVANT de
-- lire le brut, et l'efface du compte dès qu'il revient (issue inscrite, verrou ou panne). Ce qui reste compte donc les
-- traitements qui ne sont jamais revenus : le processus est mort en chemin (mémoire épuisée, arrêt brutal), ce
-- qu'aucune garde du code ne peut voir. Au-delà de `PROCESS_MAX_STARTS`, l'email passe en `failed` sans être relu.
-- Le compte dit que le processus est mort pendant cet email, pas que l'email en est la cause.
-- Aucune donnée personnelle : un identifiant du registre et un nombre.

CREATE TABLE public.inbound_starts (
  inbound_id  uuid PRIMARY KEY REFERENCES public.inbound_emails(id),
  -- Borné : le code s'arrête à `PROCESS_MAX_STARTS + 1`.
  starts      smallint NOT NULL CHECK (starts BETWEEN 0 AND 100)
);
ALTER TABLE public.inbound_starts OWNER TO migrator;

-- app_rw compte et oublie un début ; il ne supprime rien et ne rattache pas un compteur à un autre email.
-- Rejouer un email (OPERATIONS §3) : `migrator` supprime la ligne avec l'issue `failed`.
GRANT SELECT, INSERT ON public.inbound_starts TO app_rw;
GRANT UPDATE (starts) ON public.inbound_starts TO app_rw;
