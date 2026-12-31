#!/usr/bin/env bash
# Pose le mot de passe du rôle de lecture seule `app_ro`, créé par les migrations : chiffres de l'équipe, empreinte d'audit et
# contrôle du bot. Lancé dans un conteneur, à chaque livraison (deploy.sh) ou à chaque démarrage du pod (Helm). Même fichier
# dans deploy/stack et deploy/helm/waqf/files.
# Le mot de passe passe par l'entrée standard de psql, et une commande en échec n'est pas recopiée dans le journal.
set -euo pipefail
secret=$(</run/secrets/db_ro_password)
[[ $secret =~ ^[0-9a-f]{64}$ ]] || { echo "app-ro.sh : secret db_ro_password mal formé (64 chiffres hexadécimaux attendus)" >&2; exit 1; }
PGPASSWORD=$(</run/secrets/superuser_password)
export PGPASSWORD
printf "SET log_min_error_statement = 'panic'; SET log_statement = 'none'; SET log_min_duration_statement = -1;\nALTER ROLE app_ro PASSWORD '%s';\n" "$secret" |
	psql --quiet --no-psqlrc -v ON_ERROR_STOP=1 -h /run/waqf-pg -U postgres -d postgres
