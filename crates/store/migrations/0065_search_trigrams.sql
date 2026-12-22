-- P2-T5b — Index de recherche sans extension (SPEC F-SEARCH-1, AC-SEARCH-1-3). Une suite de mots est cherchée n'importe
-- où dans le texte (« مسجد » trouve « المسجد ») : un index de mots (`tsvector`) ne le permet pas, `pg_trgm` exigerait le
-- superutilisateur. On indexe donc, avec la classe GIN intégrée des tableaux, les trigrammes (suites de trois caractères)
-- de chaque forme stockée `*_search` (migration 0062) : un texte qui contient les mots contient tous leurs trigrammes.
-- L'index donne les lignes candidates, `strpos` garde le sens exact (suite de mots, `%` et `_` simples caractères).

-- Trigrammes d'un texte, dans l'ordre, doublons compris (GIN les retire) ; tableau vide sous trois caractères.
-- `string_to_array(…, NULL)` coupe en caractères en un seul passage : coût linéaire (environ 0,5 ms par Kio en dev),
-- là où `substr` à chaque position serait quadratique sur un texte UTF-8.
CREATE FUNCTION public.search_trigrams(input text) RETURNS text[]
LANGUAGE plpgsql IMMUTABLE STRICT PARALLEL SAFE
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
  out text[] := '{}';
  a text;
  b text;
  ch text;
BEGIN
  FOREACH ch IN ARRAY string_to_array(input, NULL) LOOP
    IF a IS NOT NULL THEN
      out := array_append(out, a || b || ch);
    END IF;
    a := b;
    b := ch;
  END LOOP;
  RETURN out;
END
$$;

-- Les index se calculent avec les droits de qui écrit la ligne (`app_rw`), et avec ceux du propriétaire des tables
-- (`migrator`) pour `ANALYZE`, l'autovacuum et `REINDEX` : sans ce droit, l'autovacuum échouerait sur ces tables quand
-- la fonction appartient à un autre rôle (base migrée en superutilisateur, comme en test).
REVOKE EXECUTE ON FUNCTION public.search_trigrams(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.search_trigrams(text) TO app_rw, migrator;

-- Créés dans la transaction de la migration (`CREATE INDEX CONCURRENTLY` ne peut pas y tourner) : chaque index bloque
-- les écritures de sa table le temps de sa construction, jamais les lectures (OPERATIONS §2).
CREATE INDEX conversations_subject_trigrams_idx ON public.conversations USING gin (public.search_trigrams(subject_search));
CREATE INDEX contacts_name_trigrams_idx ON public.contacts USING gin (public.search_trigrams(name_search));
CREATE INDEX contact_emails_email_trigrams_idx ON public.contact_emails USING gin (public.search_trigrams(email_search));
CREATE INDEX messages_body_trigrams_idx ON public.messages USING gin (public.search_trigrams(body_search));

-- Demandes dont l'objet, le nom ou une adresse du contact, ou un message échangé (reçu, réponse publique en file ou
-- envoyée) contient `words` (déjà normalisés, au moins trois caractères ; plus court : aucune, l'appelant cherche alors
-- sans index). `enable_seqscan = off`, limité à cette fonction : sur un mot fréquent, le planificateur préférerait lire
-- toute la table et recalculer les trigrammes de chaque ligne (environ 30 s pour 100 000 messages en dev) plutôt que
-- l'index (environ 0,15 s).
CREATE FUNCTION public.search_hits(words text) RETURNS SETOF uuid
LANGUAGE sql STABLE STRICT
SET search_path = pg_catalog, pg_temp
SET enable_seqscan = off
ROWS 1000
AS $$
  SELECT c.id FROM public.conversations c
  WHERE char_length(words) >= 3
    AND public.search_trigrams(c.subject_search) @> public.search_trigrams(words) AND strpos(c.subject_search, words) > 0
  UNION
  SELECT c.id FROM public.contacts ct JOIN public.conversations c ON c.contact_id = ct.id
  WHERE char_length(words) >= 3
    AND public.search_trigrams(ct.name_search) @> public.search_trigrams(words) AND strpos(ct.name_search, words) > 0
  UNION
  SELECT c.id FROM public.contact_emails ce JOIN public.conversations c ON c.contact_id = ce.contact_id
  WHERE char_length(words) >= 3
    AND public.search_trigrams(ce.email_search) @> public.search_trigrams(words) AND strpos(ce.email_search, words) > 0
  UNION
  SELECT m.conversation_id FROM public.messages m
  WHERE char_length(words) >= 3
    AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent')))
    AND public.search_trigrams(m.body_search) @> public.search_trigrams(words) AND strpos(m.body_search, words) > 0
$$;

REVOKE EXECUTE ON FUNCTION public.search_hits(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.search_hits(text) TO app_rw;
