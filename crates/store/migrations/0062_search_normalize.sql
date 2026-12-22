-- P2-T5a — Forme de recherche d'un texte (SPEC F-SEARCH-1), la même que `domain::search::normalize` : minuscules Unicode
-- (collation intégrée `pg_unicode_fast`, indépendante de la collation de la base), retrait des accents combinants
-- latins, des signes coraniques, des harakat (tashkil), de l'alif suscrit, du tatweel et des invisibles (largeur nulle,
-- marques et contrôles de direction, BOM), une lettre pour une autre (latin accentué → lettre de base ; أ إ آ ٱ → ا ;
-- ى → ي ; ة → ه ; ؤ → و ; ئ → ي ; chiffres arabes-indiens et persans → 0-9 ; sigma final → σ), puis chaque suite de
-- blancs réduite à une espace. Les `translate` reprennent `FOLD_FROM` et `FOLD_TO` du code, coupées par écriture et
-- chacune passée seulement si le texte contient une de ses lettres (`translate` coûte en proportion de sa table : 3 à
-- 10 fois plus rapide qu'une seule table) ; un test compare la sortie de cette fonction à celle du code sur tout Unicode
-- (écarts connus listés dans le test). Aucune extension.
CREATE FUNCTION public.search_normalize(input text) RETURNS text
LANGUAGE plpgsql IMMUTABLE STRICT PARALLEL SAFE
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
  s text := regexp_replace(lower(input COLLATE pg_unicode_fast), '[\u0300-\u036F\u0610-\u061A\u061C\u0640\u064B-\u065F\u0670\u06D6-\u06DC\u06DF-\u06E8\u06EA-\u06ED\u200B-\u200F\u202A-\u202E\u2066-\u2069\uFEFF]', '', 'g');
BEGIN
  IF s ~ '[àáâãäåçèéêëìíîïñòóôõöøùúûüýÿ]' THEN s := translate(s, 'àáâãäåçèéêëìíîïñòóôõöøùúûüýÿ', 'aaaaaaceeeeiiiinoooooouuuuyy'); END IF;
  IF s ~ '[āăąćĉċčďđēĕėęěĝğġģĥħĩīĭįıĵķĺļľŀłńņňōŏőŕŗřśŝşšșţťŧțũūŭůűųŵŷźżž]' THEN s := translate(s, 'āăąćĉċčďđēĕėęěĝğġģĥħĩīĭįıĵķĺļľŀłńņňōŏőŕŗřśŝşšșţťŧțũūŭůűųŵŷźżž', 'aaaccccddeeeeegggghhiiiiijklllllnnnooorrrsssssttttuuuuuuwyzzz'); END IF;
  IF s ~ '[أإآٱىةؤئ]' THEN s := translate(s, 'أإآٱىةؤئ', 'اااايهوي'); END IF;
  IF s ~ '[٠١٢٣٤٥٦٧٨٩۰۱۲۳۴۵۶۷۸۹]' THEN s := translate(s, '٠١٢٣٤٥٦٧٨٩۰۱۲۳۴۵۶۷۸۹', '01234567890123456789'); END IF;
  IF s ~ '[ς]' THEN s := translate(s, 'ς', 'σ'); END IF;
  RETURN regexp_replace(s, '[\u0009-\u000D\u0020\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]{2,}|[\u0009-\u000D\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]', ' ', 'g');
END
$$;

-- Exécutable à sa création par PUBLIC : on retire ce droit, puis on l'accorde au seul rôle qui écrit les lignes dont
-- les colonnes ci-dessous sont calculées (le calcul se fait avec les droits de qui écrit).
REVOKE EXECUTE ON FUNCTION public.search_normalize(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.search_normalize(text) TO app_rw;

-- Forme normalisée stockée à l'écriture : la recherche la lit sans la recalculer (le calcul coûte de 3 à plus de 10 Mo/s
-- selon l'écriture, mesure de la PR 274). Colonnes générées : jamais écrites par l'application, recalculées à chaque changement de la source
-- (dont l'effacement d'un contact). Lisibles par `app_rw` avec le reste de la table (droits de table). Chaque ajout
-- réécrit la table sous verrou exclusif (OPERATIONS §2) ; l'index viendra avec P2-T5b.
ALTER TABLE public.conversations ADD COLUMN subject_search text GENERATED ALWAYS AS (public.search_normalize(subject)) STORED;
ALTER TABLE public.contacts ADD COLUMN name_search text GENERATED ALWAYS AS (public.search_normalize(display_name)) STORED;
ALTER TABLE public.contact_emails ADD COLUMN email_search text GENERATED ALWAYS AS (public.search_normalize(email::text)) STORED;
ALTER TABLE public.messages ADD COLUMN body_search text GENERATED ALWAYS AS (public.search_normalize(body_text)) STORED;
