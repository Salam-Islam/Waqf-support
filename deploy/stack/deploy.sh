#!/usr/bin/env bash
# Livraison (P0-T9b3, OPERATIONS §2). Lancé sur le serveur par l'utilisateur deploy, jamais par la CI.
# Usage : deploy.sh sha256:<64 caractères hexadécimaux>   (un digest, jamais une étiquette)
# Environnement : WAQF_STATE (dossier où est noté le digest en service), WAQF_DOMAIN, WAQF_SECRETS et WAQF_BLOBS (compose.yaml),
# WAQF_HTTPS_PORT (facultatif, 443 par défaut), WAQF_BACKUPS (dossier des sauvegardes ; /srv/waqf/backups par défaut, le
# dossier que posent setup-server.sh et waqf-backup.service), WAQF_CONFIG (config.toml de l'application ; celui de ce
# dossier par défaut). Si cette configuration règle `audit_anchor_to` (empreinte d'audit, docs/OPERATIONS.md §2),
# l'option compose.audit.yaml est ajoutée à la pile (commande de vérification). De même,
# `WAQF_SEND_SECRET=oui` ajoute compose.send.yaml, qui exige le secret mailbox-send (P2-T38a), et `clamd_socket` dans la
# configuration ajoute compose.antivirus.yaml (P1-T7c2) : l'antivirus démarre après un succès, et sa panne n'annule rien.
# De même, `ai_relay` vers le relais de la pile ajoute compose.relay.yaml (P6-T11c2).
# Et `[voice]` vers le service de la pile ajoute compose.voice.yaml (P1-T25e).
# Étapes : signature et attestation SBOM vérifiées (identité exacte du workflow de main) avant toute commande Docker ;
# image tirée ; dès qu'une base existe, sauvegarde (backup.sh --before-migration) juste avant la migration, et sans
# sauvegarde réussie rien n'est migré (le retour arrière remet l'ancienne image, jamais l'ancien schéma) ;
# migrations (« expand » seulement, compatibles avec la version en service) ; mot de passe du rôle de lecture seule ; démarrage ; tests de fumée
# (/readyz sur le réseau interne, /healthz par Caddy). En cas d'échec : retour automatique au digest précédent, noté seulement après un succès.
set -euo pipefail

# Dépôt d'où viennent le code, les images et leur signature : Salam-Islam/Waqf-support, ou la copie de l'organisation, notée par
# root dans ce fichier à l'installation (P2-T54e). Même bloc dans chaque script : la copie de root ne lit rien qui soit à deploy.
readonly SOURCE=${WAQF_PREFIX:-}/etc/waqf/source
repo=Salam-Islam/Waqf-support
[[ ! -e $SOURCE ]] || repo=$(<"$SOURCE")
[[ $repo =~ ^[A-Za-z0-9-]+/[A-Za-z0-9._-]+$ ]] || {
	echo "dépôt illisible dans $SOURCE : « Organisation/Dépôt » attendu" >&2
	exit 1
}
readonly IMAGE=ghcr.io/${repo,,}
readonly IDENTITY=https://github.com/$repo/.github/workflows/ci.yml@refs/heads/main
readonly ISSUER=https://token.actions.githubusercontent.com
readonly DIGEST_PATTERN='^sha256:[0-9a-f]{64}$'
# Tests de fumée : 30 essais espacés de 2 s.
readonly SMOKE_ATTEMPTS=30

die() {
	echo "deploy.sh : $*" >&2
	exit 1
}

[[ $# -eq 1 && $1 =~ $DIGEST_PATTERN ]] || die "usage : deploy.sh sha256:<64 caractères hexadécimaux> (jamais une étiquette)"
readonly DIGEST=$1
readonly STATE=${WAQF_STATE:?dossier WAQF_STATE exigé}
[[ -d $STATE ]] || die "WAQF_STATE : dossier absent"
# Une seule livraison à la fois (P2-T22a) : deux livraisons entrelaceraient sauvegarde, migration, démarrage et digest
# noté. Verrou rendu par le système à la fin du script, même sur erreur.
exec 9>"$STATE/deploy.lock"
flock --nonblock 9 || die "une autre livraison est en cours (verrou $STATE/deploy.lock), rien n'est fait"
readonly DOMAIN=${WAQF_DOMAIN:?domaine exigé}
# Vérifié avant tout : sans ce dossier, compose refuserait la pile plus loin avec un message moins clair.
[[ -d ${WAQF_BLOBS:?dossier WAQF_BLOBS exigé (brut des emails, voir docs/OPERATIONS.md)} ]] || die "WAQF_BLOBS : dossier absent"
readonly DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# Option de l'empreinte d'audit : décidée par la configuration elle-même, jamais par un second réglage qui pourrait la
# contredire.
readonly CONFIG=${WAQF_CONFIG:-$DIR/config.toml}
[[ -r $CONFIG ]] || die "configuration illisible : $CONFIG"
files=(--file "$DIR/compose.yaml")
if grep -Eq '^[[:space:]]*audit_anchor_to[[:space:]]*=' "$CONFIG"; then
	files+=(--file "$DIR/compose.audit.yaml")
fi
# Option de l'antivirus (P1-T7c2) : décidée par la configuration elle-même, comme l'empreinte d'audit.
antivirus=non
if grep -Eq '^[[:space:]]*clamd_socket[[:space:]]*=' "$CONFIG"; then
	antivirus=oui
	files+=(--file "$DIR/compose.antivirus.yaml")
	antivirus_sha=$(cat "$DIR/antivirus/clamd.conf" "$DIR/antivirus/freshclam.conf" | sha256sum) || die "réglages de l'antivirus illisibles ($DIR/antivirus)"
	export WAQF_ANTIVIRUS_SHA=${antivirus_sha%% *}
fi
# Option du relais d'IA (P6-T11c2) : de même. Un proxy de l'organisation, à une autre adresse, n'ajoute rien.
relay=non
if grep -Eq "^[[:space:]]*ai_relay[[:space:]]*=[[:space:]]*[\"']http://relay:3128[\"']" "$CONFIG"; then
	relay=oui
	files+=(--file "$DIR/compose.relay.yaml")
	# Une seule apostrophe rendrait toute commande `docker compose` illisible : refusée ici, avec son nom.
	[[ ${WAQF_AI_HOSTS:-} != *[!A-Za-z0-9.\ -]* ]] || die "WAQF_AI_HOSTS : des noms seuls, séparés par des espaces, sans port ni chemin (waqf.env)"
elif grep -Eq '^[[:space:]]*ai_relay[[:space:]]*=' "$CONFIG"; then
	echo "deploy.sh : ai_relay n'est pas \"http://relay:3128\" : proxy de l'organisation, relais de la pile non ajouté (OPERATIONS §2)" >&2
fi
# Option de la voix (P1-T25e) : de même, seulement si `[voice]` vise le service de la pile. Sans son modèle, elle tournerait en boucle.
voice=non
if grep -Eq "^[[:space:]]*url[[:space:]]*=[[:space:]]*[\"']http://voice:8080/v1[\"']" "$CONFIG"; then
	voice=oui
	files+=(--file "$DIR/compose.voice.yaml")
	model=$STATE/voice/${WAQF_VOICE_FILE:-ggml-small-q5_1.bin}
	# Lisible par tous : le conteneur tourne sous un autre utilisateur.
	[[ -f $model && $(stat -L -c %A "$model") == ???????r?? && $(stat -L -c %A "$STATE/voice") == ?????????[xt] ]] ||
		die "modèle de voix absent ou illisible par le conteneur ($model) : lancer voice-model.sh, ou retirer [voice] (OPERATIONS §2)"
elif grep -Eq '^[[:space:]]*\[voice\]' "$CONFIG"; then
	echo "deploy.sh : [voice] ne vise pas \"http://voice:8080/v1\" : serveur de l'organisation, service de voix de la pile non ajouté (OPERATIONS §2)" >&2
fi
# Option du fournisseur d'envoi séparé (P2-T38a) : un secret de plus pour app. Toute autre valeur est une faute de frappe.
case ${WAQF_SEND_SECRET:-non} in
oui) files+=(--file "$DIR/compose.send.yaml") ;;
non) ;;
*) die "WAQF_SEND_SECRET : « oui » ou « non » attendu (waqf.env)" ;;
esac
readonly files
# Empreintes des fichiers montés (P2-T22e) : étiquettes des services qui les lisent, qu'un fichier changé recrée.
config_sha=$(sha256sum <"$CONFIG") || die "empreinte de $CONFIG impossible"
caddyfile_sha=$(sha256sum <"$DIR/Caddyfile") || die "empreinte du Caddyfile impossible"
export WAQF_CONFIG_SHA=${config_sha%% *} WAQF_CADDYFILE_SHA=${caddyfile_sha%% *}

ref="$IMAGE@$DIGEST"
cosign verify "$ref" --certificate-identity "$IDENTITY" --certificate-oidc-issuer "$ISSUER" >/dev/null ||
	die "signature absente ou invalide : $ref"
cosign verify-attestation --type cyclonedx "$ref" --certificate-identity "$IDENTITY" --certificate-oidc-issuer "$ISSUER" >/dev/null ||
	die "attestation SBOM absente ou invalide : $ref"

# Sortie de l'application limitée au courrier (waqf-egress.service, posé par setup-server.sh) : sans ce filtre, le
# réseau `mail` de compose.yaml donnerait à l'application tout Internet. Vérifié avant toute commande Docker.
systemctl is-active --quiet waqf-egress.service ||
	die "filtre de sortie inactif (waqf-egress.service) : relancer setup-server.sh, voir docs/OPERATIONS.md"

# L'antivirus et le relais d'IA ont chacun leur pont vers Internet : la version du filtre posée sur l'hôte doit le connaître.
readonly EGRESS=${WAQF_EGRESS:-/run/waqf-egress}
[[ $antivirus == non ]] || grep -qxF waqf-av "$EGRESS" 2>/dev/null ||
	die "filtre de sortie sans l'antivirus (pont waqf-av absent de $EGRESS) : relancer setup-server.sh, voir docs/OPERATIONS.md"
[[ $relay == non ]] || grep -qxF waqf-ai "$EGRESS" 2>/dev/null ||
	die "filtre de sortie sans le relais d'IA (pont waqf-ai absent de $EGRESS) : relancer setup-server.sh, voir docs/OPERATIONS.md"

previous=""
if [[ -f $STATE/current-digest ]]; then
	previous=$(<"$STATE/current-digest")
	[[ $previous =~ $DIGEST_PATTERN ]] || die "digest en service illisible : $STATE/current-digest"
fi

compose() {
	docker compose --project-directory "$DIR" "${files[@]}" "$@"
}

# Un nom refusé arrête le relais après `up`, qui réussit quand même : il doit tourner sans redémarrer pendant quelques secondes.
relay_state() { docker inspect --format '{{.State.Status}} {{.RestartCount}}' "$(compose ps --quiet relay)"; }
relay_steady() {
	local before
	before=$(relay_state) && sleep 4 && [[ $before == "running "* && $(relay_state) == "$before" ]]
}

# `/readyz` (base et rôle) n'est pas public : lu depuis le conteneur Caddy, sur le réseau interne. Puis `/healthz` par
# le Caddy de cette machine, joint directement (`--resolve`) : on teste le serveur et son TLS, pas ce que répond le DNS.
smoke() {
	local attempt
	for ((attempt = 0; attempt < SMOKE_ATTEMPTS; attempt++)); do
		if [[ $(compose exec -T caddy wget -q -T 2 -O- http://app:8080/readyz 2>/dev/null) == ready &&
			$(curl --silent --max-time 2 --resolve "$DOMAIN:${WAQF_HTTPS_PORT:-443}:127.0.0.1" \
				"https://$DOMAIN/healthz") == ok ]]; then
			return 0
		fi
		sleep 2
	done
	return 1
}

# Une version a déjà été en service : sa base doit être là. Sinon (WAQF_VOLUMES oublié ou faux dans waqf.env, dossier
# recopié à la main sur un serveur aux noms d'avant, P2-T50d), Compose créerait une base vide à côté de la vraie.
[[ -z $previous ]] || docker volume inspect "${WAQF_VOLUMES:-waqf}_pgdata" >/dev/null ||
	die "base de la version en service introuvable (volume ${WAQF_VOLUMES:-waqf}_pgdata) : voir WAQF_VOLUMES et rename-stack.sh, OPERATIONS §2"

export WAQF_APP_DIGEST=$DIGEST WAQF_IMAGE=$IMAGE
compose pull app || die "image non tirée, version en service inchangée"
# Sauvegarde juste avant la migration (audit du 9 déc. 2026, G10). Décidée sur l'état réel, pas sur le fichier du digest :
# dès qu'un conteneur PostgreSQL de la pile existe (même arrêté, même après une première livraison ratée), la base est
# démarrée puis sauvegardée, et sans sauvegarde réussie rien n'est migré. Aucun conteneur : rien n'a encore été créé.
postgres=$(docker ps --all --quiet --filter label=com.docker.compose.project=waqf --filter label=com.docker.compose.service=postgres) ||
	die "état de la base illisible (docker ps), version en service inchangée"
if [[ -n $postgres ]]; then
	# `--no-recreate` (P2-T22a) : on sauvegarde la base EN SERVICE. Si compose.yaml a changé l'image de PostgreSQL, elle
	# n'est prise qu'au démarrage de la pile, après la migration ; sinon la sauvegarde partirait d'une base déjà recréée.
	compose up --detach --wait --no-recreate postgres || die "base non démarrée, version en service inchangée"
	export WAQF_BACKUPS=${WAQF_BACKUPS:-/srv/waqf/backups}
	"$DIR/backup.sh" --before-migration ||
		die "sauvegarde avant migration en échec, version en service inchangée (dossier $WAQF_BACKUPS absent ? voir docs/OPERATIONS.md §3)"
else
	echo "deploy.sh : aucune base encore créée, pas de sauvegarde" >&2
fi
# Pour « waqf rollback » quand la version en service ne lira plus la base (P2-T54h) : la dernière sauvegarde encore à son schéma. Une
# livraison ratée a pu changer la base ; la sauvegarde de la suivante est alors trop tardive, et rien d'autre ne le verrait. Noté
# avant de migrer, sous « version, schéma, sauvegarde ». Livrer de nouveau la même version n'y change rien.
readonly LEAVING=$STATE/leaving
if [[ -n $previous && $previous != "$DIGEST" && -n $postgres ]]; then
	# shellcheck disable=SC2016 # développé dans le conteneur
	schema=$(compose exec -T postgres sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec psql -h /run/waqf-pg -U postgres -X -q -At -v ON_ERROR_STOP=1 -d waqf' \
		<<<'SELECT max(version) FROM public._sqlx_migrations WHERE success') && [[ $schema =~ ^[1-9][0-9]*$ ]] || schema=0
	known=$schema readable=-
	if [[ -r $LEAVING && $(<"$LEAVING") =~ ^$previous\ ([0-9]+)\ (-|avant-migration-[0-9TZ]+\.dump)$ ]]; then
		known=${BASH_REMATCH[1]} readable=${BASH_REMATCH[2]}
	fi
	if ((schema > 0 && schema == known)); then
		readable=$(find "$WAQF_BACKUPS" -maxdepth 1 -name 'avant-migration-*.dump' -printf '%f\n' | sort | tail -1) || readable=""
	fi
	printf '%s\n' "$previous $known ${readable:--}" >"$LEAVING.tmp" && mv "$LEAVING.tmp" "$LEAVING" || die "$LEAVING pas écrit, version en service inchangée"
fi
compose run --rm migrate || die "migrations en échec, version en service inchangée"
# Rôle créé par les migrations, donc après elles ; à chaque livraison, donc aussi sur un serveur installé avant (P2-T54j).
compose run --rm read-only-role ||
	die "mot de passe du rôle de lecture seule non posé (secret db_ro_password absent ou mal formé ?), version en service inchangée"
# `render` (copie reconstruite des images, P1-T7b2) tourne avec la même image que `app` : démarré et rétabli avec elle.
if compose up --detach --wait app caddy render && smoke; then
	printf '%s\n' "$DIGEST" >"$STATE/current-digest.tmp"
	mv "$STATE/current-digest.tmp" "$STATE/current-digest"
	[[ $previous == "$DIGEST" || ! -e $LEAVING ]] || mv "$LEAVING" "$STATE/replaced" || true
	echo "déployé : $DIGEST"
	# Sans lui, les originaux restent fermés : un échec se dit, sans annuler la livraison.
	[[ $antivirus == non ]] || compose up --detach clamd freshclam ||
		echo "deploy.sh : antivirus non démarré, les originaux des pièces jointes restent fermés (OPERATIONS §7)" >&2
	[[ $relay == non ]] || { compose up --detach relay && relay_steady; } ||
		echo "deploy.sh : relais d'IA non démarré, aucun service d'IA extérieur n'est joignable (OPERATIONS §2)" >&2
	[[ $voice == non ]] || compose up --detach --wait --wait-timeout 120 voice ||
		echo "deploy.sh : service de voix non démarré, « Parler » répond que la voix n'a pas pu être lue (OPERATIONS §2)" >&2
	exit 0
fi

[[ -n $previous ]] || die "tests de fumée en échec, et aucune version précédente à rétablir"
echo "deploy.sh : tests de fumée en échec, retour à $previous" >&2
export WAQF_APP_DIGEST=$previous
compose up --detach --wait app caddy render && smoke || die "retour arrière en échec : intervention manuelle (OPERATIONS §2)"
die "déploiement refusé, version précédente rétablie : $previous"
