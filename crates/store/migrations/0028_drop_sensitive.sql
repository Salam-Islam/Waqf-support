-- Décision du propriétaire (9 déc. 2026) : une demande « sensible » (changement d'admin, etc.) est traitée par toute
-- l'équipe comme les autres. Une étiquette ordinaire suffit (`tags`, P1-T11b). La colonne `sensitive` disparaît, et
-- avec elle la visibilité réservée, l'audit des lectures et le refus de résolution. Aucun code ne la posait à `true`
-- hors des tests. Les droits par colonne (0002) qui la nommaient partent avec elle.
ALTER TABLE public.conversations DROP COLUMN sensitive;
