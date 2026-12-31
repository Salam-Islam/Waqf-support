#!/usr/bin/env bash
# Changer l'adresse web d'une application installée (P2-T54g), par exemple d'un nom d'essai au vrai. Lancé par la commande waqf :
#   sudo waqf domain support.mon-association.org
# Une clé d'accès ne vaut que pour l'adresse où elle a été créée (WebAuthn) : personne n'entre plus avec la sienne. Un propriétaire reçoit
# ici un lien ; les autres entrent avec un code de récupération. L'ancienne adresse revient si la nouvelle ne répond pas en HTTPS.
# WAQF_PREFIX (tests seulement) : dossier mis devant les chemins du serveur.
set -euo pipefail
umask 022

readonly PREFIX=${WAQF_PREFIX:-}
readonly TARGET=$PREFIX/srv/waqf/stack
readonly PATTERN='^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$'
readonly EMAIL_PATTERN='^[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$'
# Certificat compris : 60 essais espacés de 2 s.
readonly ATTEMPTS=${WAQF_DOMAIN_ATTEMPTS:-60}

die() {
	echo "waqf domain : $*" >&2
	exit 1
}
# setsid : un Ctrl-C arrêterait Docker au milieu du changement, malgré le trap.
compose() { runuser -u deploy -- setsid --wait env HOME="$PREFIX/home/deploy" "$TARGET/waqf-compose" "$@"; }

[[ $# -eq 1 ]] || die "usage : sudo waqf domain <nouvelle adresse>"
readonly NEW=$1
[[ $NEW =~ $PATTERN ]] || die "adresse invalide : $NEW (sans https://, sans /, en minuscules)"
set -a
# shellcheck source=/dev/null
. "$TARGET/waqf.env"
set +a
readonly OLD=$WAQF_DOMAIN ENV_FILE=$TARGET/waqf.env CONFIG=${WAQF_CONFIG:?configuration exigée (waqf.env)}
exec 8>"$TARGET.lock"
flock --nonblock 8 || die "une livraison ou une restauration est en cours"
exec 9>>"${WAQF_STATE:?dossier WAQF_STATE exigé (waqf.env)}/deploy.lock"
flock --nonblock 9 || die "une livraison est en cours"
[[ $(grep -c '^WAQF_DOMAIN=' "$ENV_FILE") == 1 && $(grep -c '^public_origin = ' "$CONFIG") == 1 ]] ||
	die "adresse introuvable, ou écrite deux fois, dans $ENV_FILE ou $CONFIG"
[[ -n $(getent ahosts "$NEW" || true) ]] || die "$NEW ne mène nulle part : créer d'abord l'enregistrement DNS vers cette machine"

if [[ $NEW == "$OLD" ]]; then
	cat <<TXT
https://$OLD est déjà l'adresse en service : un changement interrompu est terminé, puis le propriétaire choisi perd ses clés
d'accès et ses codes de récupération, et reçoit un lien pour en créer d'autres.
TXT
else
	cat <<TXT
Adresse en service : https://$OLD
Nouvelle adresse   : https://$NEW

  - Les clés d'accès de tout le monde cessent de marcher : elles sont liées à l'adresse. Vous recevrez ici un lien pour un propriétaire ;
    les autres entrent avec un de leurs codes de récupération, puis créent une nouvelle clé. Vérifiez qu'ils les ont.
  - Les codes de récupération de ce propriétaire sont effacés aussi, comme les invitations qu'il a envoyées et qui attendent.
  - Les liens déjà envoyés (suivi d'une demande, invitation) ne marchent plus tant que l'ancienne adresse ne mène pas à la nouvelle.
  - L'envoi réglé dans l'application s'arrête : un propriétaire l'enregistre de nouveau dans « Réglages », « Envoi des emails ».
  - Le formulaire et le bot posés sur votre site, et les liens déjà donnés vers le centre d'aide, sont à refaire avec la nouvelle adresse.
TXT
fi
read -r -p "Adresse email d'un propriétaire : " owner || owner=""
[[ $owner =~ $EMAIL_PATTERN ]] || die "adresse email invalide ; rien n'a été changé"
# Vérifié avant : après le changement, une faute de frappe laisserait tout le monde dehors.
# shellcheck disable=SC2016 # développé dans le conteneur
known=$(compose exec -T postgres sh -c 'PGPASSWORD=$(cat /run/secrets/superuser_password) exec psql -h /run/waqf-pg -U postgres -X -q -At -v ON_ERROR_STOP=1 -v address="$1" -d waqf' sh "$owner" \
	<<<"SELECT count(*) FROM public.agents WHERE lower(email) = lower(:'address') AND role = 'owner' AND disabled_at IS NULL") || die "comptes illisibles : sudo waqf status ; rien n'a été changé"
[[ $known == 1 ]] || die "$owner n'est pas un propriétaire actif de l'application ; rien n'a été changé"
read -r -p "Écrivez « oui » pour continuer : " answer || answer=""
[[ $answer == oui ]] || die "rien n'a été changé"

# draft <fichier> <expression sed> : nouveau texte à côté, propriétaire et droits gardés.
draft() { cp -p "$1" "$1.nouveau" && sed "$2" "$1" >"$1.nouveau"; }
# use <adresse> : l'écrit partout, redémarre, et attend la réponse en HTTPS de cette machine, certificat vérifié.
use() {
	local attempt
	# Les deux textes prêts avant de remplacer l'un ou l'autre : un disque plein ne laisse pas deux adresses différentes.
	draft "$ENV_FILE" "s#^WAQF_DOMAIN=.*#WAQF_DOMAIN=$1#" && draft "$CONFIG" "s#^public_origin = .*#public_origin = \"https://$1\"#" || {
		rm -f -- "$ENV_FILE.nouveau" "$CONFIG.nouveau"
		return 2
	}
	mv -f "$ENV_FILE.nouveau" "$ENV_FILE" && mv -f "$CONFIG.nouveau" "$CONFIG" || return 1
	compose up --detach --wait app caddy </dev/null || return 1
	for ((attempt = 0; attempt < ATTEMPTS; attempt++)); do
		[[ $(curl --silent --max-time 5 --resolve "$1:${WAQF_HTTPS_PORT:-443}:127.0.0.1" "https://$1/healthz") != ok ]] || return 0
		sleep 2
	done
	return 1
}
echo "Quelques minutes au plus. Connexion coupée ? Relancez la même commande : elle finit et donne le lien."
trap '' HUP PIPE INT TERM
# Même à l'adresse en service : un passage coupé net a pu n'écrire qu'un des deux fichiers, ou ne rien redémarrer.
use "$NEW" || {
	[[ $? -ne 2 ]] || die "$ENV_FILE ou $CONFIG impossible à préparer (disque plein ?) ; rien n'a été changé"
	[[ $NEW != "$OLD" ]] || die "$NEW ne répond pas en HTTPS : sudo waqf status ; aucun accès n'a été remis à zéro"
	use "$OLD" || die "ni la nouvelle adresse ni l'ancienne ne répondent : sudo waqf status"
	die "$NEW ne répond pas en HTTPS (DNS pas encore à jour, ou ports 80 et 443 fermés) ; https://$OLD est remise, rien d'autre n'a changé"
}

echo
echo "CHANGÉ : https://$NEW"
echo "Après avoir créé sa clé d'accès, ce propriétaire crée de nouveaux codes de récupération (« Mon compte et sécurité »)."
echo "Lien pour $owner, valable 1 heure, affiché une seule fois (ne le collez nulle part) :"
compose run --rm app agent-reset --email "$owner" /etc/waqf/config.toml </dev/null ||
	die "adresse changée, mais pas de lien (raison plus haut). Avec l'email d'un propriétaire actif : sudo -u deploy -H $TARGET/waqf-compose run --rm app agent-reset --email <adresse> /etc/waqf/config.toml"
