#!/usr/bin/env bash
# Secrets de l'application dans un cluster (P2-T53, docs/KUBERNETES.md).
#   create-secrets.sh <espace de noms>             crée le Secret `waqf-secrets` ; refuse s'il existe déjà
#   create-secrets.sh <espace de noms> --mailbox   demande et enregistre le mot de passe de la boîte mail
#   create-secrets.sh <espace de noms> --offsite   demande et enregistre la clé d'accès de la copie hors du cluster (Secret `waqf-offsite`)
# Aucune valeur n'est affichée ni passée en argument (visible dans la liste des processus). Refaire les secrets d'une
# installation existante la casserait : la base garde les anciens mots de passe.
# Environnement : KUBECTL (kubectl par défaut), WAQF_SECRET_NAME (waqf-secrets par défaut),
# WAQF_OFFSITE_SECRET_NAME (waqf-offsite par défaut).
set -euo pipefail
umask 077

readonly KUBECTL=${KUBECTL:-kubectl}
readonly NAME=${WAQF_SECRET_NAME:-waqf-secrets}

die() {
	echo "create-secrets.sh : $*" >&2
	exit 1
}

[[ $# -ge 1 && $# -le 2 && $1 =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?$ && ${2:---mailbox} =~ ^--(mailbox|offsite)$ ]] ||
	die "usage : create-secrets.sh <espace de noms> [--mailbox | --offsite]"
readonly NAMESPACE=$1

if [[ ${2:-} == --offsite ]]; then
	readonly OFFSITE=${WAQF_OFFSITE_SECRET_NAME:-waqf-offsite}
	found=$("$KUBECTL" -n "$NAMESPACE" get secret "$OFFSITE" --ignore-not-found -o name) || die "cluster injoignable ou accès refusé"
	IFS= read -rp "Identifiant de la clé d'accès (droit de déposer seulement) : " access || true
	[[ $access =~ ^[A-Za-z0-9]+$ ]] || die "identifiant d'une forme inattendue, rien n'est changé"
	IFS= read -rsp "Clé secrète (rien ne s'affiche) : " secret || true
	echo >&2
	[[ $secret =~ ^[A-Za-z0-9/+=-]+$ ]] || die "clé secrète d'une forme inattendue, rien n'est changé"
	keys=$(printf '"stringData":{"access_key":"%s","secret_key":"%s"}' "$access" "$secret")
	if [[ -n $found ]]; then
		"$KUBECTL" -n "$NAMESPACE" patch secret "$OFFSITE" --type merge --patch-file /dev/stdin <<<"{$keys}"
	else
		"$KUBECTL" -n "$NAMESPACE" create -f - <<<"{\"apiVersion\":\"v1\",\"kind\":\"Secret\",\"metadata\":{\"name\":\"$OFFSITE\"},$keys}"
	fi
	exit 0
fi

# `--ignore-not-found` : absent se dit par une sortie vide ; toute autre erreur (accès, réseau) arrête ici.
found=$("$KUBECTL" -n "$NAMESPACE" get secret "$NAME" --ignore-not-found -o name) || die "cluster injoignable ou accès refusé"

if [[ ${2:-} == --mailbox ]]; then
	[[ -n $found ]] || die "Secret $NAME absent : lancer d'abord sans --mailbox"
	IFS= read -rsp "Mot de passe de la boîte mail : " password || true
	echo >&2
	[[ -n $password ]] || die "mot de passe vide, rien n'est changé"
	printf '{"data":{"mailbox-support":"%s"}}' "$(printf %s "$password" | base64 | tr -d '\n')" |
		"$KUBECTL" -n "$NAMESPACE" patch secret "$NAME" --type merge --patch-file /dev/stdin
	exit 0
fi

[[ -z $found ]] || die "Secret $NAME déjà présent, rien n'est changé"
manifest=$(printf '{"apiVersion":"v1","kind":"Secret","metadata":{"name":"%s"},"stringData":{"mailbox-support":""' "$NAME")
for key in csrf_key db_password db_ro_password ip_hash_key migrator_password superuser_password reply_key; do
	value=$(openssl rand -hex 32) || die "tirage au hasard impossible (openssl)"
	[[ $value =~ ^[0-9a-f]{64}$ ]] || die "tirage au hasard illisible (openssl)"
	manifest+=",\"$key\":\"$value\""
done
"$KUBECTL" -n "$NAMESPACE" create -f - <<<"$manifest}}"
