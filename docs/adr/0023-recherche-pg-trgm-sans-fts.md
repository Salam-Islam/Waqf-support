# ADR 0023 — Recherche des demandes : `pg_trgm` gardé, normalisation maison au lieu d'`unaccent`, pas de `tsvector`

- Statut : accepté par délégation (22 décembre 2026), à confirmer par le propriétaire. Amende l'ADR 0002 sur un seul point, la recherche (« FTS + `pg_trgm` + `unaccent` ») ;
  le reste de l'ADR 0002 ne change pas. Décision de l'orchestrateur sur relecture indépendante (Fable) de la PR 278 ; le
  propriétaire a autorisé cette nuit la modification de tout fichier pour avancer la V1.
- Contexte : la page « Demandes » cherche une suite de mots **n'importe où** dans l'objet, le nom, les adresses et les messages
  (SPEC F-SEARCH-1 et 2) : « مسجد » doit trouver « المسجد » (AC-SEARCH-1-1), en moins de 500 ms pour 100 000 messages
  (AC-SEARCH-1-3). La normalisation (P2-T5a) est stockée dans des colonnes générées `*_search` (migration 0062).

## Décision

1. **`unaccent` remplacé** par la normalisation maison `search_normalize` (SQL) et `domain::search::normalize` (Rust), même
   sortie vérifiée par un test (P2-T5a) : elle traite aussi l'arabe (tashkil, tatweel, formes d'alif, ya, ta marbuta), ce
   qu'`unaccent` ne fait pas.
2. **`pg_trgm` gardé** : index GIN `gin_trgm_ops` sur les quatre colonnes `*_search` (migration 0065). La recherche est un
   `LIKE '%…%'` dont le motif échappe `\`, `%` et `_` : même sens exact que `strpos` (test d'équivalence), l'index donne les
   candidats et `LIKE` revérifie. C'est une extension « de confiance » : `migrator`, propriétaire de la base, la crée avec
   `app migrate`, sans superutilisateur ni amorçage.
3. **Pas de `tsvector`** (plein texte par langue) : il découpe en mots et lemmatise ; « مسجد » ne trouverait plus « المسجد »
   (article collé), ni un morceau de mot ou d'adresse. Pas de classement par pertinence : les plus récentes d'abord
   (F-SEARCH-2).
4. JIT coupé pour la base et requête préparée sans nom : sans cela, 0,6 s de compilation par recherche, ou un plan générique
   qui lit l'index une fois par demande (0,47 s).

## Mesures (PostgreSQL 18.7 de dev, 100 000 messages)

- Recherche, médiane de 5 essais : mot rare 6 à 9 ms ; mot présent partout 17 à 85 ms ; mot fréquent sur la dernière heure
  5 ms (le planificateur lit alors les demandes de la période plutôt que l'index).
- Bitmap à pertes (mémoire de travail de 64 kB) : 0,11 s avec `pg_trgm`, contre 28,6 s pour la première version (trigrammes
  maison en plpgsql, revérifiés ligne par ligne) — mesures de la relecture.
- Construction des index : 3 à 4 Mo de texte normalisé par seconde (19 s contre 63 s pour la version maison, relecture).

## Conséquences et limites d'échelle

- Place : l'index des messages occupe de 1,6 à 3,6 fois le texte normalisé selon la variété du vocabulaire.
- Un mot présent dans presque tous les messages coûte une lecture de tous ses messages candidats (85 ms pour 100 000 ;
  linéaire au-delà) ; l'index ne sert que si les mots contiennent des lettres ou des chiffres formant au moins un trigramme (`pg_trgm` ignore le reste : deux lettres, `@@@`, emoji seuls font lire toutes les demandes de la période, comme avant). La période (30 jours par défaut) borne ce coût quand elle est
  courte.
- Index construits dans la transaction de migration (écritures bloquées pendant la construction, OPERATIONS §2) ; à
  reconstruire après une montée de PostgreSQL (comme les autres index sur du texte, ADR 0013).
- Plus tard, si l'usage le demande : tolérance aux fautes de frappe par les opérateurs de similarité de `pg_trgm`, avec sa
  propre tâche.
