-- Exécuté une seule fois, à la création du volume, par l'entrée de l'image postgres (superutilisateur, socket local).
-- Rôles de connexion avec leur mot de passe (secrets montés par compose.yaml, jamais dans le dépôt), puis la base,
-- propriété de migrator, en collation intégrée (ADR 0013). Les autres rôles et tout le schéma viennent des migrations :
-- `app migrate --bootstrap postgres` puis `app migrate`.
\set migrator_password `cat /run/secrets/migrator_password`
\set app_password `cat /run/secrets/db_password`
CREATE ROLE migrator LOGIN PASSWORD :'migrator_password';
CREATE ROLE app_rw LOGIN PASSWORD :'app_password';
\unset migrator_password
\unset app_password
CREATE DATABASE waqf OWNER migrator TEMPLATE template0 ENCODING 'UTF8'
  LOCALE_PROVIDER builtin BUILTIN_LOCALE 'PG_UNICODE_FAST' LOCALE 'C.UTF-8';
