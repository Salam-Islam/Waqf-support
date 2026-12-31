#!/usr/bin/env bash
# Régler la copie chiffrée hors du serveur (P2-T54c, OPERATIONS §3). Lancé en root par « waqf offsite » : quelques questions, un essai de
# l'accès, puis la première copie. L'espace doit exister : offsite-bucket.sh le crée, verrouillé, chez tout fournisseur S3, et le modèle
# de deploy/aws le crée avec la machine. Rien n'est gardé tant que l'essai (`offsite.sh --probe`) n'a pas réussi ; un réglage déjà en
# service reste donc en place si le nouveau ne marche pas.
# WAQF_PREFIX (tests seulement) : dossier mis devant les chemins du serveur.
set -euo pipefail
umask 077

readonly PREFIX=${WAQF_PREFIX:-}
readonly ROOT=$PREFIX/srv/waqf
readonly TARGET=$ROOT/stack
readonly BACKUPS=$ROOT/backups
readonly CONFIG=$ROOT/offsite.env

die() {
	echo "waqf offsite : $*" >&2
	exit 1
}
# ask <question> <forme attendue> <aide> : trois essais, réponse dans `answer`.
ask() {
	local attempt
	for attempt in 1 2 3; do
		read -r -p "$1 : " answer || die "rien n'a été changé"
		answer=${answer%/}
		[[ ! $answer =~ $2 ]] || return 0
		((attempt == 3)) || echo "  Ce n'est pas la forme attendue : $3"
	done
	die "rien n'a été changé"
}

[[ $# -eq 0 ]] || die "usage : sudo waqf offsite"
command -v age >/dev/null || die "l'outil de chiffrement « age » manque : relancer setup-server.sh (docs/OPERATIONS.md §2)"
cat <<'TXT'
Copie chiffrée de chaque nuit, hors de cette machine. À avoir sous la main :
  - l'adresse de l'espace de stockage, créé verrouillé (docs/OPERATIONS.md §3, « Mise en route ») ;
  - la clé PUBLIQUE de chiffrement, « age1… ». La clé privée reste chez vous : ne la tapez jamais ici.
TXT
[[ ! -e $CONFIG ]] || echo "Une copie est déjà réglée : elle reste en place tant que le nouveau réglage n'a pas réussi son essai."

ask "Adresse de l'espace" '^https://[a-z0-9.:-]+(/[a-z0-9.-]+)?$' "https://<serveur du fournisseur>/<nom de l'espace>"
url=$answer
if [[ $url =~ ^https://([a-z0-9.-]+\.)?s3\.([a-z0-9-]+)\.amazonaws\.com(\.cn)?(/|$) ]]; then
	region=${BASH_REMATCH[2]} aws=oui
else
	ask "Région chez ce fournisseur (par exemple fr-par)" '^[a-z0-9-]+$' "lettres minuscules, chiffres et tirets"
	region=$answer aws=non
fi
ask "Clé publique de chiffrement" '^age1[a-z0-9]{58}$' "« age1 » puis 58 lettres et chiffres"
recipient=$answer

access=""
if [[ $aws == oui ]]; then
	read -r -p "Utiliser le rôle AWS de cette machine, sans clé à garder ici ? [O/n] " answer || die "rien n'a été changé"
	[[ ! ${answer:-o} =~ ^[oOyY] ]] || access="AUTH=instance"
fi
if [[ -z $access ]]; then
	ask "Identifiant de la clé d'accès (droit de déposer seulement)" '^[A-Za-z0-9]+$' "lettres et chiffres"
	access="ACCESS_KEY=$answer"
	read -r -s -p "Clé secrète (rien ne s'affiche) : " answer || die "rien n'a été changé"
	echo
	[[ $answer =~ ^[A-Za-z0-9/+=-]+$ ]] || die "clé secrète d'une forme inattendue ; rien n'a été changé"
	access+=$'\n'"SECRET_KEY=$answer"
fi

readonly NEW=$CONFIG.nouveau
trap 'rm -f -- "$NEW"' EXIT
printf 'URL=%s\nREGION=%s\nRECIPIENT=%s\n%s\n' "$url" "$region" "$recipient" "$access" >"$NEW"
chown deploy:deploy "$NEW"
offsite() { runuser -u deploy -- env HOME="$PREFIX/home/deploy" WAQF_BACKUPS="$BACKUPS" WAQF_OFFSITE="$1" "$TARGET/offsite.sh" "${@:2}"; }
echo "Essai de l'accès…"
offsite "$NEW" --probe || die "l'essai a échoué (raison juste au-dessus) ; rien n'a été changé"
mv -f "$NEW" "$CONFIG"
echo "Première copie, tout part : elle peut durer. L'interrompre est sans danger, la suivante reprend."
if ! offsite "$CONFIG"; then
	echo "waqf offsite : réglage gardé, mais première copie en échec (raison juste au-dessus). La relancer : sudo waqf backup" >&2
	exit 2
fi
cat <<'TXT'

RÉGLÉ : une copie part chaque nuit, et « sudo waqf status » dit si elle s'arrête. Reste à faire :
  - essayer de la relire avec la clé privée (docs/OPERATIONS.md §3, « Relire la copie ») : une copie jamais relue ne compte pas ;
  - ranger ailleurs reply_key, ip_hash_key et les mots de passe des boîtes (/srv/waqf/secrets) : ils ne partent pas avec la copie ;
  - ajouter le fournisseur du stockage à la page de confidentialité, avec un âge de sauvegarde d'au moins 35 jours.
TXT
