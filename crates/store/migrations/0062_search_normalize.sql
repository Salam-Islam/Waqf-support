-- P2-T5a — Forme de recherche d'un texte (SPEC F-SEARCH-1), la même que `domain::search::normalize` : minuscules Unicode
-- (collation intégrée `pg_unicode_fast`, indépendante de la collation de la base), puis retrait des accents combinants
-- latins, des signes coraniques, des harakat (tashkil), de l'alif suscrit et du tatweel, puis une lettre pour une autre :
-- latin accentué → lettre de base ; أ إ آ ٱ → ا ; ى → ي ; ة → ه ; ؤ → و ; ئ → ي ; chiffres arabes-indiens et persans
-- → 0-9 ; sigma final → σ. Les deux chaînes de `translate` sont `FOLD_FROM` et `FOLD_TO` du code ; un test compare
-- la sortie de cette fonction à celle du code sur des textes tirés au hasard. IMMUTABLE : un index pourra s'en servir
-- (P2-T5b). Aucune extension n'est nécessaire.
CREATE FUNCTION public.search_normalize(input text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN pg_catalog.translate(
  pg_catalog.regexp_replace(
    pg_catalog.lower(input COLLATE pg_catalog.pg_unicode_fast),
    '[\u0300-\u036F\u0610-\u061A\u0640\u064B-\u065F\u0670\u06D6-\u06DC\u06DF-\u06E8\u06EA-\u06ED]', '', 'g'),
  'àáâãäåāăąçćĉċčďđèéêëēĕėęěĝğġģĥħìíîïĩīĭįıĵķĺļľŀłñńņňòóôõöøōŏőŕŗřśŝşšșţťŧțùúûüũūŭůűųŵýÿŷźżžأإآٱىةؤئ٠١٢٣٤٥٦٧٨٩۰۱۲۳۴۵۶۷۸۹ς',
  'aaaaaaaaacccccddeeeeeeeeegggghhiiiiiiiiijklllllnnnnooooooooorrrsssssttttuuuuuuuuuuwyyyzzzاااايهوي01234567890123456789σ');

-- Exécutable à sa création par PUBLIC : on retire ce droit, puis on l'accorde aux seuls rôles de l'application.
REVOKE EXECUTE ON FUNCTION public.search_normalize(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.search_normalize(text) TO app_rw, app_ro;
