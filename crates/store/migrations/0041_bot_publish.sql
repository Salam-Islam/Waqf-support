-- P5-T3b2 — Mise en ligne du bot (BOT §6.1). 1) L'identifiant d'opération de la mise en ligne est gardé avec la version, pour
-- qu'une mise en ligne rejouée (double clic, renvoi après coupure) rende la version déjà créée sans en créer une seconde.
-- Absent pour la première version, créée par une commande du serveur (P5-T3b3). Le droit INSERT d'`app_rw` sur la table
-- couvre la nouvelle colonne ; ni UPDATE ni DELETE.
ALTER TABLE public.bot_versions ADD COLUMN op_id uuid UNIQUE;

-- 2) Empreinte d'une version du bot dans l'audit (BOT §5, accord du propriétaire du 16 déc. 2026) : une valeur de détail peut
-- aussi être une empreinte SHA-256 en 64 caractères hexadécimaux minuscules. Elle désigne un contenu sans le révéler ; le
-- texte libre reste refusé. La fonction appartient à `audit_owner`, que personne ne possède : cette migration exige donc le
-- superutilisateur (`SUPERUSER_MIGRATIONS`, `app migrate --bootstrap`). Elle ne fait qu'élargir la règle : aucune ligne
-- existante ne devient invalide.
CREATE OR REPLACE FUNCTION audit.details_ok(d jsonb)
RETURNS boolean
LANGUAGE plpgsql IMMUTABLE
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  IF jsonb_typeof(d) IS DISTINCT FROM 'object' OR octet_length(d::text) > 4096
     OR (SELECT count(*) FROM jsonb_object_keys(d)) > 16 THEN
    RETURN false;
  END IF;
  RETURN NOT EXISTS (
    SELECT 1 FROM jsonb_each(d) AS e(k, v)
    WHERE k !~ '^[a-z][a-z0-9_]{0,31}$'
       OR NOT (jsonb_typeof(v) IN ('number', 'boolean')
               OR (jsonb_typeof(v) = 'string'
                   AND (v #>> '{}' ~ '^[a-z][a-z0-9_]{0,31}(\.[a-z][a-z0-9_]{0,31}){0,3}$'
                        OR v #>> '{}' ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                        OR v #>> '{}' ~ '^[0-9a-f]{64}$'))));
END $$;
