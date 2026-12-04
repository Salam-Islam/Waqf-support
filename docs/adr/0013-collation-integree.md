# ADR 0013 — Collation intégrée de PostgreSQL 18 (PG_UNICODE_FAST)

- Statut : accepté (2 décembre 2026, décision A de l'architecte, `docs/ARCHITECTE.md` §7).
- Contexte : par défaut, PostgreSQL confie l'ordre du texte à la glibc du système (`en_US.utf8` dans l'image officielle). Une mise à jour de la glibc
  (nouvelle image, nouvelle version de Debian) peut changer cet ordre : les index B-tree sur du texte deviennent alors faux **sans aucune erreur**
  (doublons acceptés malgré `UNIQUE`, lignes introuvables). C'est un risque d'intégrité silencieux, pour un bénéfice nul : l'application n'a pas besoin
  que la base trie « comme un humain ».
- Décision : toutes les bases (dev, test, production) sont créées avec le fournisseur de collation **intégré** de PostgreSQL 18 et la locale
  `PG_UNICODE_FAST`, encodage UTF-8 :
  `initdb --encoding=UTF8 --locale=C.UTF-8 --locale-provider=builtin --builtin-locale=PG_UNICODE_FAST`.
  `LC_COLLATE` et `LC_CTYPE` valent `C.UTF-8` (aucune locale de langue de la glibc). En dev : `POSTGRES_INITDB_ARGS` de `deploy/dev/compose.yaml`.
  Vérifié par le test `ac_p0_t5_database_uses_builtin_collation`.
- Pourquoi `PG_UNICODE_FAST` plutôt que `C.UTF-8` (intégré) : même tri par point de code et même stabilité, mais conversions de casse Unicode
  complètes (`upper('ß') = 'SS'`), `casefold()` et classes de caractères Unicode dans les expressions régulières, utiles pour l'arabe et le français.
- Alternatives :
  - glibc (défaut) : le risque décrit ci-dessus.
  - ICU par défaut : tri « humain », mais ses versions changent aussi l'ordre ; même risque de corruption d'index, en moins fréquent.
  - `C` (octets) : stable, mais sans aucune connaissance d'Unicode (casse, classes de caractères).
- Conséquences :
  - Le tri par défaut suit les points de code (`'B' < 'a'`, `'é'` après `'z'`). Tout tri **montré à une personne** (listes d'agents, de contacts,
    d'articles) utilise une collation ICU explicite dans la requête (`ORDER BY nom COLLATE "und-x-icu"`, ou la collation de la langue), ou se fait en Rust.
    Une collation ICU dans un `ORDER BY` ne sert pas d'index stocké : elle ne peut rien corrompre.
  - Les tables de casse Unicode de `PG_UNICODE_FAST` ne changent qu'avec une version **majeure** de PostgreSQL. Après chaque montée majeure
    (`pg_upgrade`, OPERATIONS §5) : reconstruire les index qui reposent sur `lower()`, `upper()` ou `casefold()`, y compris les index `citext`
    (`agents.email`, puis les emails des contacts), par `REINDEX`, avant la remise en service.
  - Une base de dev créée avant cet ADR doit être recréée : `just db-reset`.
  - L'image Debian `trixie` (glibc plus récente) devient envisageable, puisque l'ordre du texte ne dépend plus de la glibc.
