#!/usr/bin/env bash
# Pose ou remplace le mot de passe d'une boîte mail (P2-T38c, OPERATIONS §2). Lancé en root sur le serveur :
#   sudo bash /srv/waqf/stack/mailbox-secret.sh mailbox-support
# Le nom est celui que montre la page « Boîtes mail ». Le mot de passe se tape deux fois sans s'afficher ; il ne passe par
# aucun argument de commande (visible dans la liste des processus) et n'est jamais affiché.
# L'application le lit dans les secondes qui suivent, sans redémarrer.
# Ne jamais le lancer avec `bash -x` : la trace afficherait le mot de passe.
# Environnement : WAQF_SECRETS (dossier des secrets ; /srv/waqf/secrets par défaut).
set -euo pipefail
umask 077

die() {
	echo "mailbox-secret.sh : $*" >&2
	exit 1
}

readonly DIR=${WAQF_SECRETS:-/srv/waqf/secrets}/mailboxes
# Même forme que dans l'application (SecretName) : jamais le nom d'un autre secret, ni un chemin.
[[ $# -eq 1 && $1 =~ ^mailbox-[a-z0-9_-][a-z0-9_.-]{0,55}$ ]] ||
	die "usage : mailbox-secret.sh <nom montré par la page « Boîtes mail », par exemple mailbox-support>"
readonly NAME=$1
[[ -d $(dirname "$DIR") ]] || die "dossier des secrets absent : lancer d'abord setup-server.sh (en root)"

IFS= read -rs -p "Mot de passe de la boîte (rien ne s'affiche) : " first || die "rien n'a été tapé"
echo
IFS= read -rs -p "Le même, encore une fois : " second || die "rien n'a été tapé"
echo
[[ $first == "$second" ]] || die "les deux saisies diffèrent : rien n'a changé"
[[ -n $first ]] || die "mot de passe vide : rien n'a changé"
# L'application retire les espaces du bord (retour à la ligne d'un fichier écrit à la main) : le dire ici.
[[ $first != [[:space:]]* && $first != *[[:space:]] ]] || die "espace au début ou à la fin du mot de passe : rien n'a changé"

mkdir -p "$DIR"
chown root:waqf-secrets "$DIR"
chmod 0750 "$DIR"
# Écrit à côté puis renommé : l'application ne lit jamais un fichier à moitié écrit.
new=$(mktemp "$DIR/.nouveau.XXXXXX")
trap 'rm -f "$new"' EXIT
printf '%s' "$first" >"$new"
chown root:waqf-secrets "$new"
chmod 0440 "$new"
mv -f "$new" "$DIR/$NAME"
echo "Mot de passe « $NAME » posé. Revenez à la page « Boîtes mail » : elle doit dire qu'il est présent."
