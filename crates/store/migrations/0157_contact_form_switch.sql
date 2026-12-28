-- P2-T37a2 (SPEC F-ADMIN-1, ADR 0028) — Le formulaire de contact s'ouvre à l'écran. Version 0 : jamais enregistré,
-- la configuration du serveur vaut encore.
ALTER TABLE public.service_settings
  ADD COLUMN form_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN form_on boolean NOT NULL DEFAULT false,
  -- Sites qui montrent le formulaire, puis domaines d'adresses jetables ; `web` et `domain` les relisent plus finement. Une
  -- entrée ne contient pas d'espace : le séparateur de la seconde lecture ne peut donc pas en cacher deux.
  ADD COLUMN form_sites text[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(form_sites) = 0
           OR (cardinality(form_sites) <= 20 AND array_position(form_sites, NULL) IS NULL
               AND array_to_string(form_sites, '') !~ ' '
               AND array_to_string(form_sites, ' ') ~ '^https?://[a-z0-9.:-]+( https?://[a-z0-9.:-]+)*$')),
  ADD COLUMN form_disposable text[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(form_disposable) = 0
           OR (cardinality(form_disposable) <= 10000 AND array_position(form_disposable, NULL) IS NULL
               AND array_to_string(form_disposable, '') !~ ' '
               AND array_to_string(form_disposable, ' ') ~ '^[a-z0-9.-]+( [a-z0-9.-]+)*$')),
  ADD COLUMN form_mailbox uuid REFERENCES public.mailboxes (id),
  -- Sans boîte, personne n'accuserait réception.
  ADD CONSTRAINT service_settings_form_on CHECK (NOT form_on OR (form_mailbox IS NOT NULL AND form_version > 0));
GRANT UPDATE (form_version, form_on, form_sites, form_disposable, form_mailbox)
  ON public.service_settings TO app_rw;
