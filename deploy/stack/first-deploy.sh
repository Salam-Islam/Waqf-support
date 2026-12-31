#!/usr/bin/env bash
# Premier déploiement (P0-T9c2, OPERATIONS §2). Lancé par l'utilisateur `deploy`, depuis /srv/waqf/stack.
# Usage : WAQF_DOMAIN=<sous-domaine> ./first-deploy.sh sha256:<64 hexa>   (digest de l'image signée, jamais une étiquette)
# Vérifie la signature et l'attestation SBOM AVANT toute commande Docker, écrit `waqf.env` (variables non secrètes) et
# `config.local.toml` (config.toml avec `public_origin` du domaine), démarre PostgreSQL, joue le « bootstrap » (rôles), puis passe
# la main à deploy.sh. Les livraisons suivantes : `set -a; . ./waqf.env; set +a; ./deploy.sh sha256:<digest>`.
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
readonly DOMAIN_PATTERN='^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$'

die() {
	echo "first-deploy.sh : $*" >&2
	exit 1
}

[[ $# -eq 1 && $1 =~ $DIGEST_PATTERN ]] || die "usage : WAQF_DOMAIN=<domaine> first-deploy.sh sha256:<64 hexa> (jamais une étiquette)"
readonly DIGEST=$1
readonly DOMAIN=${WAQF_DOMAIN:?domaine exigé (WAQF_DOMAIN)}
[[ $DOMAIN =~ $DOMAIN_PATTERN ]] || die "domaine invalide : $DOMAIN"
readonly ROOT=${WAQF_ROOT:-/srv/waqf}
readonly DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# Même raison que waqf-compose : le dossier de qui lance peut être fermé à `deploy`.
cd "$DIR"

ref="$IMAGE@$DIGEST"
cosign verify "$ref" --certificate-identity "$IDENTITY" --certificate-oidc-issuer "$ISSUER" >/dev/null ||
	die "signature absente ou invalide : $ref"
cosign verify-attestation --type cyclonedx "$ref" --certificate-identity "$IDENTITY" --certificate-oidc-issuer "$ISSUER" >/dev/null ||
	die "attestation SBOM absente ou invalide : $ref"
echo "signature et SBOM vérifiés"

# `public_origin` prend le domaine ; le reste de la configuration ne change pas.
sed "s#^public_origin = .*#public_origin = \"https://$DOMAIN\"#" "$DIR/config.toml" >"$DIR/config.local.toml"
grep -q "^public_origin = \"https://$DOMAIN\"\$" "$DIR/config.local.toml" || die "public_origin introuvable dans config.toml"
# Relancé sur un serveur renommé (P2-T50d) : le nom de ses volumes est gardé, sinon la pile démarrerait sur une base vide.
volumes=$(sed -n '/^WAQF_VOLUMES=/p' "$DIR/waqf.env" 2>/dev/null || true)
cat >"$DIR/waqf.env" <<ENV
WAQF_DOMAIN=$DOMAIN
WAQF_SECRETS=$ROOT/secrets
WAQF_STATE=$ROOT/state
WAQF_BLOBS=$ROOT/blobs
WAQF_CONFIG=$DIR/config.local.toml
$volumes
ENV
set -a
. "$DIR/waqf.env"
set +a

export WAQF_APP_DIGEST=$DIGEST WAQF_IMAGE=$IMAGE
compose() { docker compose --project-directory "$DIR" --file "$DIR/compose.yaml" "$@"; }
compose pull postgres caddy
compose pull app
compose up --detach --wait postgres
compose run --rm bootstrap
exec "$DIR/deploy.sh" "$DIGEST"
