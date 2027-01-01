#!/usr/bin/env bash
# Exercice de restauration : comptes, fichiers et chaîne d'audit (audit du 9 déc. 2026, M8 et M11 ; P2-T7a ;
# OPERATIONS §3).
# Lancé chaque dimanche par waqf-restore-check.timer, sous l'utilisateur deploy ; peut aussi l'être à la main.
# Environnement : WAQF_BACKUPS (dossier des sauvegardes).
# Une sauvegarde qu'on n'a jamais restaurée n'est pas une sauvegarde. Ce script :
#   1. restaure la dernière sauvegarde nocturne dans une base jetable du même serveur PostgreSQL (jamais dans la base
#      en service), fermée aux autres rôles, et échoue à la première erreur de restauration ;
#   2. y vérifie que le schéma est là et que la chaîne d'audit est intacte ;
#   3. vérifie la chaîne d'audit de la base en service ;
#   4. vérifie que la dernière ligne d'audit de la sauvegarde, et celles relevées par les contrôles précédents
#      (`audit-heads.log`, les 60 dernières), existent encore à l'identique en service ;
#   5. vérifie que chaque compte et chaque clé d'accès en service, créés avant la sauvegarde, sont dans la base restaurée,
#      lisibles par le rôle de l'application ;
#   6. vérifie que chaque fichier attendu par la base restaurée (brut des emails, pièces jointes et leur copie, fichiers
#      des réponses) est sur le disque, et relit le contenu de FILES_READ d'entre eux, tirés au hasard (ceux déjà trouvés
#      abîmés d'abord, `files-damaged.log`). Un fichier que la base en service ne garde plus a été purgé ou effacé depuis : ce n'est pas une perte ;
#   7. supprime la base jetable, puis relève la dernière ligne d'audit en service pour les contrôles suivants.
# Le résultat est consigné dans `restore-check.last` (`OK …` ou `ECHEC …`) ; un échec se voit dans `systemctl --failed`.
# Limites, à connaître :
#   - les fichiers ne sont pas dans la sauvegarde : ce sont ceux du serveur en service qui sont vérifiés, pas leur copie
#     hors du serveur (offsite.sh, P2-T7b, si elle est réglée) ;
#   - même serveur et même disque : ce contrôle ne prouve pas la reprise après la perte du serveur ;
#   - des lignes d'audit ajoutées PUIS supprimées entre deux relevés (sauvegarde ou contrôle) ne sont pas vues ;
#   - qui peut écrire dans le dossier des sauvegardes (utilisateur deploy ou root) peut fausser les relevés, et un
#     export falsifié serait exécuté en superutilisateur par `pg_restore` : la copie hors serveur (OPERATIONS §3)
#     reste nécessaire avant la production.
set -euo pipefail

readonly BACKUPS=${WAQF_BACKUPS:?dossier WAQF_BACKUPS exigé}
readonly SCRATCH=waqf_restore_check
readonly RESULT="$BACKUPS/restore-check.last"
readonly HEADS="$BACKUPS/audit-heads.log"
readonly KEEP_HEADS=60
readonly DAMAGED="$BACKUPS/files-damaged.log"
# Fichiers relus en entier à chaque passage : au plus ce nombre, et pendant ce temps (le contrôle est borné à 30 min).
readonly FILES_READ=2000
readonly FILES_READ_SECONDS=900
# Attente avant de redemander à la base si un fichier absent est encore gardé (raccourcie par les tests).
readonly RECHECK_SECONDS=${WAQF_RECHECK_SECONDS:-60}
readonly BLOB_DIR=/var/lib/waqf/blobs # `blob_dir` de config.toml, dans le conteneur app
# Fichiers encore gardés : même règle que l'export complet (`KEPT` de store::full_export, comparés par un test).
readonly KEPT="SELECT blob_sha256 FROM public.attachments WHERE purged_at IS NULL
	UNION SELECT rendered_sha256 FROM public.attachments WHERE purged_at IS NULL AND rendered_sha256 IS NOT NULL
	UNION SELECT blob_sha256 FROM public.reply_files WHERE purged_at IS NULL
	UNION SELECT raw_sha256 FROM public.inbound_emails i WHERE raw_sha256 IS NOT NULL
		AND NOT EXISTS (SELECT 1 FROM public.inbound_purges p WHERE p.inbound_id = i.id)
		AND (NOT EXISTS (SELECT 1 FROM public.erased_raws e WHERE e.raw_sha256 = i.raw_sha256)
			OR EXISTS (SELECT 1 FROM public.messages m WHERE m.raw_blob_sha256 = i.raw_sha256 AND NOT public.message_of_erased(m.id)))
	UNION SELECT raw_blob_sha256 FROM public.messages m WHERE raw_blob_sha256 IS NOT NULL AND NOT public.message_of_erased(m.id)
		AND NOT EXISTS (SELECT 1 FROM public.inbound_emails i WHERE i.raw_sha256 = m.raw_blob_sha256)"
readonly HEAD_RE='^[0-9]+ [0-9a-f]{64}$'

cid=
reason="arrêt inattendu"
verdict=
finish() {
	local code=$?
	[[ -z $cid ]] || sql postgres <<<"DROP DATABASE IF EXISTS $SCRATCH WITH (FORCE)" >/dev/null 2>&1 || true
	if [[ -d $BACKUPS ]]; then
		if ((code == 0)) && [[ -n $verdict ]]; then
			echo "OK $(date -u +%Y-%m-%dT%H:%M:%SZ) $verdict" >"$RESULT"
		else
			echo "ECHEC $(date -u +%Y-%m-%dT%H:%M:%SZ) $reason" >"$RESULT"
		fi
	fi
}
trap finish EXIT

die() {
	reason=$*
	echo "restore-check.sh : $reason" >&2
	exit 1
}

# sql <base> : la requête est lue sur l'entrée standard. Le mot de passe est lu par le conteneur, jamais par l'hôte.
sql() {
	docker exec -i "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) PGOPTIONS="-c client_min_messages=warning" exec psql -h /run/waqf-pg -U postgres -X -q -At -v ON_ERROR_STOP=1 -d "$1"' sh "$1"
}

# count_lines <texte> : nombre de lignes, 0 pour un texte vide.
count_lines() { if [[ -z $1 ]]; then echo 0; else wc -l <<<"$1"; fi; }

# still_used <lignes « état empreinte »> : les empreintes que la base en service garde encore.
still_used() {
	{
		echo "CREATE TEMP TABLE suspects (state text NOT NULL, sha text NOT NULL);"
		echo "COPY suspects FROM STDIN (DELIMITER ' ');"
		printf '%s\n' "$1"
		echo '\.'
		echo "SELECT sha FROM suspects WHERE decode(sha, 'hex') IN ($KEPT) ORDER BY sha;"
	} | sql waqf
}

umask 077
[[ -d $BACKUPS ]] || die "dossier des sauvegardes absent : $BACKUPS"
exec 9>"$BACKUPS/.restore-check.lock"
flock --nonblock 9 || die "un autre contrôle de restauration est en cours"

latest=$(find "$BACKUPS" -maxdepth 1 -name 'waqf-*.dump' -printf '%f\n' | sort | tail -n 1) || die "dossier des sauvegardes illisible"
[[ -n $latest ]] || die "aucune sauvegarde à restaurer dans $BACKUPS"
[[ $latest =~ ^waqf-([0-9]{4})([0-9]{2})([0-9]{2})T([0-9]{2})([0-9]{2})([0-9]{2})Z\.dump$ ]] || die "nom de sauvegarde inattendu : $latest"
readonly TAKEN="${BASH_REMATCH[1]}-${BASH_REMATCH[2]}-${BASH_REMATCH[3]} ${BASH_REMATCH[4]}:${BASH_REMATCH[5]}:${BASH_REMATCH[6]}+00"
[[ -s $BACKUPS/${latest%.dump}.roles.sql ]] || die "fichier des rôles absent ou vide pour $latest"
grep -q '^CREATE ROLE app_rw' "$BACKUPS/${latest%.dump}.roles.sql" || die "fichier des rôles sans le rôle app_rw pour $latest"

found=$(docker ps --quiet --filter label=com.docker.compose.project=waqf --filter label=com.docker.compose.service=postgres) ||
	die "Docker ne répond pas"
[[ -n $found && $found != *$'\n'* ]] || die "conteneur postgres de la pile waqf introuvable (ou plusieurs)"
cid=$found

# La restauration écrit une seconde copie de la base sur le disque du serveur en service : refus sans marge large.
size_kb=$(sql waqf <<<"SELECT pg_database_size('waqf') / 1024") || die "taille de la base illisible"
free_kb=$(docker exec "$cid" sh -c 'df -Pk "${PGDATA:-/var/lib/postgresql}" | tail -n 1 | tr -s " " | cut -d " " -f 4') ||
	die "place libre illisible"
[[ $size_kb =~ ^[0-9]+$ && $free_kb =~ ^[0-9]+$ ]] || die "taille de la base ou place libre illisible"
((free_kb > 3 * size_kb)) || die "pas assez de place libre pour restaurer sans risque (moins de 3 fois la base)"

sql postgres <<<"DROP DATABASE IF EXISTS $SCRATCH WITH (FORCE)" || die "base jetable précédente impossible à supprimer"
# Même propriétaire et même collation que la base en service (initdb/10-waqf.sql, ADR 0013), fermée aux autres rôles.
sql postgres <<<"CREATE DATABASE $SCRATCH OWNER migrator TEMPLATE template0 ENCODING 'UTF8' LOCALE_PROVIDER builtin BUILTIN_LOCALE 'PG_UNICODE_FAST' LOCALE 'C.UTF-8';
REVOKE ALL ON DATABASE $SCRATCH FROM PUBLIC;" || die "base jetable impossible à créer"
docker exec -i "$cid" sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec pg_restore -h /run/waqf-pg -U postgres --exit-on-error -d waqf_restore_check' <"$BACKUPS/$latest" ||
	die "restauration de $latest en échec"

migrations=$(sql "$SCRATCH" <<<'SELECT count(*) FROM public._sqlx_migrations WHERE success') || die "schéma restauré illisible"
[[ $migrations =~ ^[1-9][0-9]*$ ]] || die "sauvegarde sans schéma (aucune migration inscrite)"

readonly CHAIN="SELECT coalesce(audit.verify_chain()::text, 'intact')"
readonly HEAD="SELECT seq || ' ' || encode(hash, 'hex') FROM audit.audit_log ORDER BY seq DESC LIMIT 1"
restored=$(sql "$SCRATCH" <<<"$CHAIN") || die "chaîne d'audit restaurée invérifiable"
[[ $restored == intact ]] || die "chaîne d'audit rompue dans la sauvegarde $latest (ligne $restored)"
live=$(sql waqf <<<"$CHAIN") || die "chaîne d'audit en service invérifiable"
[[ $live == intact ]] || die "chaîne d'audit rompue en service (ligne $live)"

# Têtes à retrouver en service : celle de la sauvegarde et celles des contrôles précédents. Chaque ligne est validée
# (un numéro, une empreinte) puis donnée à PostgreSQL comme des données (COPY), jamais collée dans une requête.
kept=()
[[ ! -e $HEADS ]] || mapfile -t kept < <(tail -n "$KEEP_HEADS" "$HEADS")
head=$(sql "$SCRATCH" <<<"$HEAD") || die "tête de la chaîne restaurée illisible"
[[ -z $head ]] || kept+=("$head")
for line in "${kept[@]}"; do
	[[ $line =~ $HEAD_RE ]] || die "relevé de tête d'audit illisible (sauvegarde ou audit-heads.log)"
done
if ((${#kept[@]} > 0)); then
	missing=$({
		echo "CREATE TEMP TABLE kept (seq bigint NOT NULL, hash text NOT NULL);"
		echo "COPY kept FROM STDIN (DELIMITER ' ');"
		printf '%s\n' "${kept[@]}"
		echo '\.'
		echo "SELECT count(*) FROM kept k WHERE NOT EXISTS (SELECT 1 FROM audit.audit_log a WHERE a.seq = k.seq AND a.hash = decode(k.hash, 'hex'));"
	} | sql waqf) || die "recherche des têtes relevées en échec"
	[[ $missing == 0 ]] || die "$missing ligne(s) d'audit relevée(s) plus tôt n'existent plus à l'identique en service (journal réécrit ou tronqué)"
fi

# Comptes et clés d'accès (P2-T7a). Dix minutes de marge : une création pas encore validée au moment de l'export.
expected=$(sql waqf <<<"SELECT 'a ' || id FROM public.agents WHERE created_at < timestamptz '$TAKEN' - interval '10 minutes'
UNION ALL SELECT 'p ' || encode(credential_id, 'hex') FROM public.agent_passkeys WHERE created_at < timestamptz '$TAKEN' - interval '10 minutes'") ||
	die "comptes en service illisibles"
accounts=$(grep -c '^a ' <<<"$expected") || true
passkeys=$(grep -c '^p ' <<<"$expected") || true
if [[ -n $expected ]]; then
	lost=$({
		echo "CREATE TEMP TABLE expected (kind text NOT NULL, id text NOT NULL);"
		echo "GRANT SELECT ON expected TO app_rw;"
		echo "COPY expected FROM STDIN (DELIMITER ' ');"
		printf '%s\n' "$expected"
		echo '\.'
		echo "SET ROLE app_rw;"
		echo "SELECT count(*) FROM expected e WHERE NOT EXISTS (SELECT 1 FROM public.agents a WHERE e.kind = 'a' AND a.id::text = e.id)
			AND NOT EXISTS (SELECT 1 FROM public.agent_passkeys p WHERE e.kind = 'p' AND encode(p.credential_id, 'hex') = e.id);"
	} | sql "$SCRATCH") || die "comparaison des comptes en échec"
	[[ $lost =~ ^[0-9]+$ ]] || die "comparaison des comptes illisible"
	[[ $lost == 0 ]] || die "$lost compte(s) ou clé(s) d'accès en service absent(s) de la sauvegarde $latest"
fi

# Fichiers (P2-T7a). Le dossier est fermé à l'utilisateur deploy : un conteneur sans réseau, sans droit et en lecture
# seule, à l'utilisateur des fichiers, les lit. Il ne rend que des empreintes.
files=$(sql "$SCRATCH" <<<"SELECT encode(blob_sha256, 'hex') FROM ($KEPT) k ORDER BY random()") || die "liste des fichiers attendus illisible"
total=$(count_lines "$files")
read_count=0
gone=0
used=
if ((total > 0)); then
	# Un fichier déjà trouvé abîmé est relu d'abord : sinon le tirage suivant le raterait, et le contrôle redirait OK.
	[[ ! -s $DAMAGED ]] || files=$({
		grep -xF -f "$DAMAGED" <<<"$files" || true
		grep -vxF -f "$DAMAGED" <<<"$files" || true
	})
	app=$(docker ps --all --quiet --filter label=com.docker.compose.project=waqf --filter label=com.docker.compose.service=app --filter label=com.docker.compose.oneoff=False) ||
		die "Docker ne répond pas"
	[[ -n $app && $app != *$'\n'* ]] || die "conteneur app de la pile waqf introuvable (ou plusieurs)"
	blobs=$(docker inspect --format "{{range .Mounts}}{{if eq .Destination \"$BLOB_DIR\"}}{{if eq .Type \"volume\"}}type=volume,source={{.Name}}{{else}}type=bind,source={{.Source}}{{end}}{{end}}{{end}}" "$app") ||
		die "dossier des fichiers illisible"
	[[ -n $blobs ]] || die "dossier des fichiers introuvable dans le conteneur app"
	image=$(docker inspect --format '{{.Image}}' "$cid") || die "image de PostgreSQL illisible"
	# `--mount` plutôt que `--volume` : un dossier disparu est une erreur, Docker ne le recrée pas vide. `--init` : un arrêt
	# du contrôle arrête aussi la lecture.
	# shellcheck disable=SC2016 # développé dans le conteneur
	checked=$(docker run --rm --init --interactive --pull never --network none --read-only --cap-drop ALL --security-opt no-new-privileges \
		--user 65532:65532 --memory 256m --pids-limit 32 --mount "$blobs,target=/blobs,readonly" --entrypoint bash "$image" -c '
			n=0 read=0
			while read -r sha; do
				file=/blobs/sha256/${sha:0:2}/${sha:2:2}/$sha
				if [[ ! -f $file || -L $file ]]; then
					echo "absent $sha"
				elif ((read < $1 && SECONDS < $2)); then
					read=$((read + 1))
					sum=$(sha256sum <"$file") || sum=
					[[ ${sum%% *} == "$sha" ]] || echo "altere $sha"
				fi
				n=$((n + 1))
			done
			echo "fin $n $read"' bash "$FILES_READ" "$FILES_READ_SECONDS" <<<"$files") || die "lecture des fichiers en échec"
	[[ ${checked##*$'\n'} =~ ^fin\ ([0-9]+)\ ([0-9]+)$ && ${BASH_REMATCH[1]} == "$total" ]] || die "lecture des fichiers interrompue"
	read_count=${BASH_REMATCH[2]}
	bad=$(sed '$d' <<<"$checked")
	if [[ -n $bad ]]; then
		! grep -qvE '^(absent|altere) [0-9a-f]{64}$' <<<"$bad" || die "lecture des fichiers : réponse illisible"
		# Demandé APRÈS la lecture : une purge ou un effacement passé entre-temps n'est pas une perte. Les deux suppriment le
		# fichier juste avant de valider en base : s'il reste des suspects, la question est posée de nouveau plus tard.
		used=$(still_used "$bad") || die "recherche des fichiers manquants en échec"
		if [[ -n $used ]]; then
			sleep "$RECHECK_SECONDS"
			used=$(still_used "$bad") || die "recherche des fichiers manquants en échec"
		fi
		gone=$(($(count_lines "$bad") - $(count_lines "$used")))
	fi
	damaged=
	[[ -z $used ]] || damaged=$(sed -n 's/^altere //p' <<<"$bad" | grep -xF -f <(printf '%s\n' "$used")) || true
	printf '%s' "${damaged:+$damaged$'\n'}" >"$DAMAGED"
fi

sql postgres <<<"DROP DATABASE IF EXISTS $SCRATCH WITH (FORCE)" || die "base jetable impossible à supprimer"

now_head=$(sql waqf <<<"$HEAD") || die "tête de la chaîne en service illisible"
if [[ -n $now_head ]]; then
	[[ $now_head =~ $HEAD_RE ]] || die "tête de la chaîne en service illisible"
	{
		[[ ! -e $HEADS ]] || tail -n "$((KEEP_HEADS - 1))" "$HEADS" | grep -vxF -- "$now_head" || true
		echo "$now_head"
	} >"$HEADS.tmp"
	mv "$HEADS.tmp" "$HEADS"
fi

# En dernier : un fichier perdu ne revient pas tout seul, et ne doit pas arrêter le suivi de la chaîne d'audit.
if [[ -n $used ]]; then
	names=$(head -n 5 <<<"$used" | cut -c 1-12 | tr '\n' ' ')
	die "$(count_lines "$used") fichier(s) encore attendu(s) par la base, absent(s) du disque ou abîmé(s), dont : ${names% }"
fi

verdict="$latest migrations=$migrations têtes=${#kept[@]} comptes=$accounts clés=$passkeys fichiers=$total lus=$read_count partis=$gone"
echo "restauration vérifiée : $latest (migrations : $migrations, chaîne d'audit intacte, ${#kept[@]} relevé(s) retrouvé(s), comptes : $accounts, clés d'accès : $passkeys, fichiers : $total dont $read_count relus et $gone purgés depuis)"
