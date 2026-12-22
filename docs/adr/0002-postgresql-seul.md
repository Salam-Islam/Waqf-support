# ADR 0002 — PostgreSQL 18 comme unique stockage structuré

- Statut : accepté. Recherche amendée par l'ADR 0023 (22 déc. 2026) : `pg_trgm` gardé, `unaccent` remplacé par la normalisation maison, pas de `tsvector`.
- Contexte : données surtout textuelles, besoins transactionnels forts (état + événement + outbox), recherche multilingue, file de travaux, temps réel.
- Décision : PostgreSQL 18, sans Redis ni broker. La file est la table `outbox` (`SKIP LOCKED`), le temps réel passe par `LISTEN/NOTIFY` relayé en SSE, la recherche par FTS + `pg_trgm` + `unaccent`. Les fichiers vont dans un stockage objet S3.
- Alternatives :
  - SQLite/libSQL : plus simple, mais moins adapté au multi-processus, sans NOTIFY, avec un écosystème PITR moins mûr.
  - Meilisearch : inutile à ce volume.
  - SurrealDB : trop jeune.
- Conséquences : une seule chose à sauvegarder et à restaurer. Passage à PostgreSQL 19 (sorti le 19 novembre 2026) à partir de la version 19.2.
