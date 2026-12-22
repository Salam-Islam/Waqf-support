-- Audit du 22 déc. 2026 (R1) — Reprise des images condamnées faute de réponse du service `render`. La règle de 0023 ne
-- laissait jamais sortir de `error` : une panne du service rendait l'image d'un fidèle définitivement invisible, alors
-- qu'elle est saine. Seule la commande du serveur (`app images-retry`, rôle `migrator`) peut remettre une image en
-- attente, et seulement après ses trois essais comptés (`limits::RENDER_MAX_ATTEMPTS`) : une image que `render` a refusée
-- comme illisible n'y a pas droit. Elle repasse alors par `render`. Pour `app_rw`, rien ne change : `pending` → `clean` ou `error`, et rien
-- d'autre. Un refus (`rejected`) ou un fichier infecté ne bouge pour personne.
CREATE OR REPLACE FUNCTION public.attachments_scan_transition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.scan IS DISTINCT FROM OLD.scan
     AND NOT (OLD.scan = 'pending' AND NEW.scan IN ('clean', 'error'))
     AND NOT (OLD.scan = 'error' AND NEW.scan = 'pending' AND OLD.render_attempts >= 3
              AND current_user = 'migrator') THEN
    RAISE EXCEPTION 'transition de scan interdite' USING ERRCODE = '23514';
  END IF;
  RETURN NEW;
END $$;
