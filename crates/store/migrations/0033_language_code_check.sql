-- P1-T13c3 — La langue d'une demande fait partie de l'état décidé : `store::conversation::read` la relit par
-- `Locale::parse` avant toute écriture. Une valeur illisible (écrite à la main, ou par un import futur) rendrait la
-- demande inmodifiable (tri, réponse, réception des emails suivants). Seul un code de langue en minuscules
-- (`Locale::as_str` : 2 ou 3 lettres) entre donc en base, pour la demande comme pour chaque message.

ALTER TABLE public.conversations ADD CONSTRAINT conversations_language_code CHECK (language ~ '^[a-z]{2,3}$');
ALTER TABLE public.messages ADD CONSTRAINT messages_language_code CHECK (language ~ '^[a-z]{2,3}$');
