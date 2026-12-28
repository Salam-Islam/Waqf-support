-- P2-T37b (SPEC F-ADMIN-1, ADR 0028) — L'envoi des réponses, les accusés de réception et l'email canari s'allument à
-- l'écran. Version 0 : jamais enregistré, la configuration du serveur vaut encore. `mail_origin` : l'adresse publique de
-- l'installation où une personne l'a décidé ; ailleurs (base restaurée, copiée), rien ne part.
ALTER TABLE public.service_settings
  ADD COLUMN mail_version bigint NOT NULL DEFAULT 0,
  ADD COLUMN mail_sending text CHECK (mail_sending IN ('off', 'replies', 'replies_acks')),
  ADD COLUMN mail_canary boolean NOT NULL DEFAULT false,
  ADD COLUMN mail_origin text CHECK (length(mail_origin) BETWEEN 1 AND 300),
  ADD CONSTRAINT service_settings_mail_saved
    CHECK ((mail_version = 0) = (mail_sending IS NULL) AND (mail_version = 0) = (mail_origin IS NULL)),
  ADD CONSTRAINT service_settings_mail_canary CHECK (NOT mail_canary OR mail_version > 0);
GRANT UPDATE (mail_version, mail_sending, mail_canary, mail_origin) ON public.service_settings TO app_rw;
