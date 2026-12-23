-- P2-T8a (SPEC F-ADMIN-1) — Réglages changés depuis l'application : une seule ligne, deux groupes. Un groupe vide
-- (jamais enregistré) laisse les valeurs de la configuration du serveur ; il est entier ou absent. Les bornes sont celles
-- de `domain::service_settings`. Dans le second groupe, 0 veut dire « jamais » : rien n'est fermé ni supprimé.
CREATE TABLE public.service_settings (
  singleton                    boolean PRIMARY KEY DEFAULT true CHECK (singleton),
  everyday_version             bigint NOT NULL DEFAULT 0,
  auto_resolve_hours           integer CHECK (auto_resolve_hours BETWEEN 24 AND 8760),
  reply_cancel_secs            integer CHECK (reply_cancel_secs BETWEEN 0 AND 30),
  sla_low_first_hours          integer CHECK (sla_low_first_hours BETWEEN 1 AND sla_low_resolution_hours),
  sla_low_resolution_hours     integer CHECK (sla_low_resolution_hours BETWEEN 1 AND 8760),
  sla_normal_first_hours       integer CHECK (sla_normal_first_hours BETWEEN 1 AND sla_normal_resolution_hours),
  sla_normal_resolution_hours  integer CHECK (sla_normal_resolution_hours BETWEEN 1 AND 8760),
  sla_high_first_hours         integer CHECK (sla_high_first_hours BETWEEN 1 AND sla_high_resolution_hours),
  sla_high_resolution_hours    integer CHECK (sla_high_resolution_hours BETWEEN 1 AND 8760),
  sla_urgent_first_hours       integer CHECK (sla_urgent_first_hours BETWEEN 1 AND sla_urgent_resolution_hours),
  sla_urgent_resolution_hours  integer CHECK (sla_urgent_resolution_hours BETWEEN 1 AND 8760),
  lasting_version              bigint NOT NULL DEFAULT 0,
  auto_close_hours             integer CHECK (auto_close_hours = 0 OR auto_close_hours BETWEEN 168 AND 8760),
  raw_days                     integer CHECK (raw_days = 0 OR raw_days BETWEEN 45 AND 3650),
  sent_file_days               integer CHECK (sent_file_days = 0 OR sent_file_days BETWEEN 90 AND 3650),
  CHECK (num_nulls(auto_resolve_hours, reply_cancel_secs, sla_low_first_hours, sla_low_resolution_hours,
                   sla_normal_first_hours, sla_normal_resolution_hours, sla_high_first_hours, sla_high_resolution_hours,
                   sla_urgent_first_hours, sla_urgent_resolution_hours) IN (0, 10)),
  CHECK (num_nulls(auto_close_hours, raw_days, sent_file_days) IN (0, 3))
);
INSERT INTO public.service_settings DEFAULT VALUES;

ALTER TABLE public.service_settings OWNER TO migrator;

-- app_rw : lit et change les réglages ; la ligne unique ne s'ajoute ni ne s'efface. app_ro : aucun droit.
GRANT SELECT ON public.service_settings TO app_rw;
GRANT UPDATE (everyday_version, auto_resolve_hours, reply_cancel_secs, sla_low_first_hours, sla_low_resolution_hours,
              sla_normal_first_hours, sla_normal_resolution_hours, sla_high_first_hours, sla_high_resolution_hours,
              sla_urgent_first_hours, sla_urgent_resolution_hours, lasting_version, auto_close_hours, raw_days,
              sent_file_days) ON public.service_settings TO app_rw;
