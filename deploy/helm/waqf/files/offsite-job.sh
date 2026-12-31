#!/usr/bin/env bash
# Copie chiffrée hors du cluster (P2-T53b2) : prépare l'outil et les réglages, essaie une clé jamais vue, puis lance offsite.sh, le même
# que sur une machine. Tourne dans un pod à part (templates/offsite.yaml) : celui de l'application ne sort toujours pas vers le Web.
# Environnement : URL, REGION, RECIPIENT, AGE_URL, AGE_SHA256, WAQF_BACKUPS, WAQF_OFFSITE (réglages écrits ici), WAQF_KEYS (clé d'accès).
set -euo pipefail
umask 077

readonly STATE=$WAQF_BACKUPS/offsite
readonly TOOLS=${WAQF_OFFSITE%/*}
readonly KEYS=${WAQF_KEYS:-/run/secrets}
readonly AGE=$STATE/age.tgz

die() {
	echo "copie hors du cluster : $*" >&2
	exit 1
}
genuine() { echo "$AGE_SHA256  $1" | sha256sum --check --status 2>/dev/null; }

# Créé par la sauvegarde, avec son propre propriétaire ; à root, c'est Kubernetes qui l'a créé faute de mieux (backup.sh le remplace).
[[ -w $STATE && $(stat -c %u "$STATE") == "$(stat -c %u "$WAQF_BACKUPS")" ]] || die "dossier $STATE absent : l'application n'a pas encore démarré avec ce réglage"
if ! genuine "$AGE"; then
	curl --disable --silent --show-error --fail --location --proto =https --connect-timeout 30 --max-time 600 --retry 3 --max-filesize 104857600 \
		--output "$AGE.part" "$AGE_URL" || die "outil de chiffrement pas téléchargé ($AGE_URL)"
	genuine "$AGE.part" || die "l'outil téléchargé n'a pas l'empreinte attendue ; il n'est pas lancé"
	mv "$AGE.part" "$AGE"
fi
tar --extract --gzip --file "$AGE" --directory "$TOOLS" --strip-components 1 --no-same-owner age/age || die "outil de chiffrement illisible"
PATH=$TOOLS:$PATH

access=$(<"$KEYS/access_key")
printf 'URL=%s\nREGION=%s\nRECIPIENT=%s\nACCESS_KEY=%s\nSECRET_KEY=%s\n' "$URL" "$REGION" "$RECIPIENT" "$access" "$(<"$KEYS/secret_key")" >"$WAQF_OFFSITE"

# Espace ou clé jamais essayés : la clé doit déposer, sans savoir lire ni effacer.
target=$(printf '%s\n' "$URL" "$RECIPIENT" "$access" | sha256sum)
if [[ $(cat "$STATE/probed" 2>/dev/null) != "$target" ]]; then
	bash "${0%/*}/offsite.sh" --probe
	echo "$target" >"$STATE/probed"
fi
exec bash "${0%/*}/offsite.sh"
