-- P0-T6 — Journal d'audit chaîné (DATA_MODEL.md, ARCHITECTURE §7). Jamais modifiée après fusion.
-- Numérotée 0003 : 0002 est réservée à P0-T5b. Comme 0001, elle s'exécute en superutilisateur (création de rôle, propriétaires).

-- ===== Durcissement de la base =====
-- Sans TEMPORARY, aucun rôle ne peut créer d'objet dans pg_temp, vecteur classique de détournement d'une fonction SECURITY DEFINER.
DO $$
BEGIN
  EXECUTE format('REVOKE TEMPORARY ON DATABASE %I FROM PUBLIC', current_database());
END $$;

-- ===== Propriétaire de l'audit =====
-- audit_owner ne se connecte jamais et personne n'en est membre : ni migrator ni l'application ne possèdent le journal,
-- donc aucun d'eux ne peut le modifier, désactiver ses déclencheurs ou le supprimer. Seul un superutilisateur le peut.
DO $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'audit_owner') THEN
    BEGIN
      CREATE ROLE audit_owner NOLOGIN;
    EXCEPTION WHEN duplicate_object OR unique_violation THEN
      NULL;
    END;
  END IF;
END $$;

CREATE SCHEMA audit AUTHORIZATION audit_owner;
REVOKE ALL ON SCHEMA audit FROM PUBLIC;
GRANT USAGE ON SCHEMA audit TO audit_writer, app_rw, app_ro;

-- ===== Détails =====
-- Objet plat d'au plus 16 clés (domain::limits::AUDIT_DETAILS_MAX_ENTRIES), clés « [a-z][a-z0-9_]{0,31} », valeurs : nombre, booléen,
-- code « a.b.c » ou uuid. Aucun email, aucune phrase. Au plus 4 Kio en texte (AUDIT_DETAILS_MAX_BYTES), même pour un nombre géant.
CREATE FUNCTION audit.details_ok(d jsonb)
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
                        OR v #>> '{}' ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'))));
END $$;

-- ===== Table =====
-- Aucune colonne de texte libre : codes, identifiants et empreintes seulement (INV-11).
CREATE TABLE audit.audit_log (
  seq        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  at         timestamptz NOT NULL DEFAULT now(),
  actor_kind text NOT NULL CHECK (actor_kind IN ('agent','contact','system','bot')),
  actor_id   uuid,
  action     text NOT NULL CHECK (action ~ '^[a-z][a-z0-9_]{0,31}(\.[a-z][a-z0-9_]{0,31}){0,3}$'),
  target     text CHECK (target ~ '^[a-z][a-z_]{0,31}:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
  ip_hash    bytea CHECK (octet_length(ip_hash) = 32),        -- HMAC-SHA-256 à clé de l'IP, jamais l'IP en clair
  details    jsonb NOT NULL DEFAULT '{}' CHECK (audit.details_ok(details)),
  prev_hash  bytea NOT NULL UNIQUE CHECK (octet_length(prev_hash) = 32),
  hash       bytea NOT NULL CHECK (octet_length(hash) = 32),
  -- Un agent ou un contact est toujours identifié ; un job ou le bot ne l'est jamais.
  CONSTRAINT audit_actor_id CHECK ((actor_kind IN ('agent','contact')) = (actor_id IS NOT NULL))
);

-- Une seule ligne, verrouillée (FOR UPDATE) par chaque écriture pour sérialiser la chaîne. Contrairement à un verrou consultatif,
-- aucun autre rôle ne peut la verrouiller : FOR UPDATE exige le droit UPDATE, réservé à audit_writer.
CREATE TABLE audit.chain_lock (id boolean PRIMARY KEY DEFAULT true CHECK (id));
INSERT INTO audit.chain_lock DEFAULT VALUES;

-- ===== Empreinte =====
-- hash = SHA-256(prev_hash || ligne canonique en UTF-8). La ligne canonique ne dépend d'aucun réglage de session :
-- « audit-v1 », puis, séparés par un saut de ligne : horodatage en microsecondes depuis l'époque Unix, actor_kind,
-- actor_id (vide si absent), action, target (vide si absent), ip_hash en hexadécimal (vide si absent), details en texte jsonb.
-- Aucun champ ne contient de saut de ligne brut (le texte jsonb les échappe), et details vient en dernier : la ligne est sans ambiguïté.
-- seq n'en fait pas partie : l'ordre est fixé par prev_hash, et un numéro perdu par un rollback ne casse rien.
CREATE FUNCTION audit.audit_hash(prev_hash bytea, at timestamptz, actor_kind text, actor_id uuid, action text, target text,
                                 ip_hash bytea, details jsonb)
RETURNS bytea
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
RETURN pg_catalog.sha256(prev_hash || pg_catalog.convert_to(pg_catalog.concat_ws(E'\n',
  'audit-v1',
  (extract(epoch FROM at) * 1000000)::bigint::text,
  actor_kind,
  coalesce(actor_id::text, ''),
  action,
  coalesce(target, ''),
  coalesce(pg_catalog.encode(ip_hash, 'hex'), ''),
  details::text), 'UTF8'));

-- ===== Écriture =====
-- Seul chemin d'écriture de l'application, dans sa propre transaction (à appeler en dernier, en READ COMMITTED).
-- Le verrou de chain_lock sérialise la chaîne (prev_hash UNIQUE interdit en plus toute bifurcation) ; l'attente est bornée.
CREATE FUNCTION audit.audit_append(p_actor_kind text, p_actor_id uuid, p_action text, p_target text, p_ip_hash bytea,
                                   p_details jsonb)
RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
SET lock_timeout = '2s'
AS $$
DECLARE
  v_prev bytea;
  v_at   timestamptz;
  v_seq  bigint;
BEGIN
  PERFORM 1 FROM audit.chain_lock FOR UPDATE;
  SELECT a.hash INTO v_prev FROM audit.audit_log AS a ORDER BY a.seq DESC LIMIT 1;
  v_prev := coalesce(v_prev, pg_catalog.decode(pg_catalog.repeat('00', 32), 'hex'));
  v_at := pg_catalog.clock_timestamp();
  INSERT INTO audit.audit_log (at, actor_kind, actor_id, action, target, ip_hash, details, prev_hash, hash)
  VALUES (v_at, p_actor_kind, p_actor_id, p_action, p_target, p_ip_hash, p_details, v_prev,
          audit.audit_hash(v_prev, v_at, p_actor_kind, p_actor_id, p_action, p_target, p_ip_hash, p_details))
  RETURNING seq INTO v_seq;
  RETURN v_seq;
END $$;

-- ===== Vérification =====
-- Renvoie le seq de la première ligne dont la chaîne est rompue (empreinte précédente ou empreinte fausse), NULL si tout est intact.
-- Limite connue : la suppression des dernières lignes ne se voit pas ici ; c'est le rôle de l'export quotidien hors de la base.
CREATE FUNCTION audit.verify_chain()
RETURNS bigint
LANGUAGE plpgsql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
  v_prev bytea := pg_catalog.decode(pg_catalog.repeat('00', 32), 'hex');
  r      audit.audit_log;
BEGIN
  FOR r IN SELECT * FROM audit.audit_log ORDER BY seq LOOP
    IF r.prev_hash IS DISTINCT FROM v_prev
       OR r.hash IS DISTINCT FROM audit.audit_hash(r.prev_hash, r.at, r.actor_kind, r.actor_id, r.action, r.target,
                                                   r.ip_hash, r.details) THEN
      RETURN r.seq;
    END IF;
    v_prev := r.hash;
  END LOOP;
  RETURN NULL;
END $$;

-- ===== Ajout seul =====
-- Personne d'autre qu'un superutilisateur ne peut modifier, supprimer ou vider le journal. ENABLE ALWAYS : les déclencheurs
-- restent actifs même en session_replication_role = replica.
CREATE FUNCTION audit.refuse_change()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  RAISE EXCEPTION 'audit_log est en ajout seul' USING ERRCODE = 'insufficient_privilege';
END $$;

CREATE TRIGGER no_update_delete BEFORE UPDATE OR DELETE ON audit.audit_log
  FOR EACH ROW EXECUTE FUNCTION audit.refuse_change();
CREATE TRIGGER no_truncate BEFORE TRUNCATE ON audit.audit_log
  FOR EACH STATEMENT EXECUTE FUNCTION audit.refuse_change();
ALTER TABLE audit.audit_log ENABLE ALWAYS TRIGGER no_update_delete;
ALTER TABLE audit.audit_log ENABLE ALWAYS TRIGGER no_truncate;

-- ===== Propriété et droits =====
ALTER TABLE    audit.audit_log     OWNER TO audit_owner;
ALTER TABLE    audit.chain_lock    OWNER TO audit_owner;
ALTER FUNCTION audit.details_ok(jsonb) OWNER TO audit_owner;
ALTER FUNCTION audit.audit_hash(bytea, timestamptz, text, uuid, text, text, bytea, jsonb) OWNER TO audit_owner;
ALTER FUNCTION audit.verify_chain()    OWNER TO audit_owner;
ALTER FUNCTION audit.refuse_change()   OWNER TO audit_owner;
ALTER FUNCTION audit.audit_append(text, uuid, text, text, bytea, jsonb) OWNER TO audit_writer;

-- Une fonction est exécutable par PUBLIC à sa création : on retire ce droit partout, puis on accorde le strict nécessaire.
REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA audit FROM PUBLIC;

-- audit_writer : verrouiller la chaîne, lire la dernière empreinte, ajouter une ligne. Rien d'autre.
GRANT SELECT, UPDATE ON audit.chain_lock TO audit_writer;
GRANT SELECT, INSERT ON audit.audit_log TO audit_writer;
GRANT EXECUTE ON FUNCTION audit.audit_hash(bytea, timestamptz, text, uuid, text, text, bytea, jsonb) TO audit_writer, app_ro;
GRANT EXECUTE ON FUNCTION audit.details_ok(jsonb) TO audit_writer;
-- app_rw : aucun droit sur les tables ; il écrit seulement par audit_append, dans sa transaction.
GRANT EXECUTE ON FUNCTION audit.audit_append(text, uuid, text, text, bytea, jsonb) TO app_rw;
-- app_ro (rapports, export) : lecture et vérification.
GRANT SELECT ON audit.audit_log TO app_ro;
GRANT EXECUTE ON FUNCTION audit.verify_chain() TO app_ro;
