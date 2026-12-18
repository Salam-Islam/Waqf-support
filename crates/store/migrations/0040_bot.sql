-- P5-T3a — Bot à boutons (BOT §5, ADR 0016) : changements en attente, opérations, versions en ajout seul, pointeur.
-- Le plan est vérifié par `domain::bot` avant d'entrer et à chaque lecture (`kb::bot_format`) ; les CHECK ne sont qu'un
-- filet. Plan et textes sont gardés en `text`, octet pour octet tels que `kb::bot_format` les écrit (`jsonb` retrierait
-- les clés et changerait les octets dont l'empreinte de version dépend). Limites : `BOT_FILE_MAX_BYTES` (524288),
-- `BOT_LANGUAGES_MAX` (30), note de 300 caractères.
-- Remplace la table `bot_trees` prévue jusqu'ici, jamais créée.

-- Une ligne par mise en ligne, jamais modifiée ni supprimée par l'application (droits ci-dessous). Les textes sont
-- copiés dans la version : modifier ou archiver une réponse ne change pas ce que voit le public.
CREATE TABLE public.bot_versions (
  number          bigint PRIMARY KEY CHECK (number >= 1),
  origin          text NOT NULL CHECK (origin IN ('first', 'publish', 'fix', 'withdraw', 'rollback')),
  languages       text[] NOT NULL CHECK (cardinality(languages) BETWEEN 1 AND 30),
  plan            text NOT NULL CHECK (octet_length(plan) <= 524288),
  texts           text NOT NULL CHECK (octet_length(texts) <= 4194304),  -- 8 × 512 Kio
  content_digest  bytea NOT NULL CHECK (octet_length(content_digest) = 32),
  record_digest   bytea NOT NULL CHECK (octet_length(record_digest) = 32),
  note            text NOT NULL DEFAULT '' CHECK (char_length(note) <= 300),
  author_id       uuid REFERENCES public.agents(id),  -- absent : commande du serveur (première version)
  approver_id     uuid REFERENCES public.agents(id),
  created_at      timestamptz NOT NULL,
  CHECK ((origin = 'first') = (author_id IS NULL)),
  CHECK (approver_id IS NULL OR approver_id <> author_id)
);

-- Le pointeur : une seule ligne, créée arrêtée et sans version. « En ligne » n'est pas écrit dans la version.
CREATE TABLE public.bot_live (
  id           smallint PRIMARY KEY DEFAULT 1 CHECK (id = 1),
  version      bigint REFERENCES public.bot_versions(number),
  state        text NOT NULL CHECK (state IN ('running', 'stopped')),
  changed_by   uuid REFERENCES public.agents(id),
  changed_at   timestamptz,
  CHECK (version IS NOT NULL OR state = 'stopped')
);
INSERT INTO public.bot_live (id, version, state) VALUES (1, NULL, 'stopped');

-- Les changements en attente : une seule ligne, plan et textes courts au format du fichier d'échange, sans réponses.
CREATE TABLE public.bot_draft (
  id            smallint PRIMARY KEY DEFAULT 1 CHECK (id = 1),
  format        integer NOT NULL CHECK (format >= 1),
  revision      bigint NOT NULL CHECK (revision >= 0),
  next_id       bigint NOT NULL CHECK (next_id BETWEEN 1 AND 4294967295),
  base_version  bigint REFERENCES public.bot_versions(number),
  plan          text NOT NULL CHECK (octet_length(plan) <= 524288),
  updated_by    uuid NOT NULL REFERENCES public.agents(id),
  updated_at    timestamptz NOT NULL
);

-- Une ligne par geste depuis la version en ligne : sorte de geste (`gesture`) et cible, jamais de texte. Le plan d'avant n'est gardé que pour
-- les derniers gestes (annulation) ; l'auteur, pour tous. Vidée à la mise en ligne.
CREATE TABLE public.bot_draft_ops (
  id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  op_id       uuid NOT NULL UNIQUE,
  revision    bigint NOT NULL CHECK (revision >= 0),
  gesture     text NOT NULL CHECK (gesture ~ '^[a-z_]{1,32}$'),
  target      bigint CHECK (target BETWEEN 1 AND 4294967295),
  author_id   uuid NOT NULL REFERENCES public.agents(id),
  created_at  timestamptz NOT NULL,
  previous    text CHECK (octet_length(previous) <= 524288)
);

ALTER TABLE public.bot_versions OWNER TO migrator;
ALTER TABLE public.bot_live OWNER TO migrator;
ALTER TABLE public.bot_draft OWNER TO migrator;
ALTER TABLE public.bot_draft_ops OWNER TO migrator;

-- app_rw : une version s'ajoute et se lit ; le pointeur se lit et se déplace ; les changements en attente et les
-- gestes s'écrivent, et les gestes se vident à la mise en ligne. app_ro : aucun droit.
GRANT SELECT, INSERT ON public.bot_versions TO app_rw;
GRANT SELECT, UPDATE (version, state, changed_by, changed_at) ON public.bot_live TO app_rw;
GRANT SELECT, INSERT, UPDATE (format, revision, next_id, base_version, plan, updated_by, updated_at) ON public.bot_draft TO app_rw;
GRANT SELECT, INSERT, DELETE, UPDATE (previous) ON public.bot_draft_ops TO app_rw;
