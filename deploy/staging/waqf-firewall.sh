#!/usr/bin/env bash
# Pare-feu du staging (ufw), posé par setup-server.sh à chaque passage (P2-T22a, OPERATIONS §2). Lancé en root.
# Entrée : tout refusé sauf 80/tcp et 443/tcp (Caddy), plus SSH :
#   - si WireGuard est configuré (WAQF_WG_CONF, /etc/wireguard/wg0.conf par défaut) : son port UDP (ListenPort) est
#     ouvert, et SSH (22/tcp) n'est joignable QUE par l'interface wg0 ;
#   - sinon (serveur neuf, avant WireGuard) : 22/tcp ouvert, sans quoi plus aucun accès hors console.
# Sans ce choix, relancer setup-server.sh (nouvelle version de cosign, filtre de sortie) rouvrait SSH à Internet et
# fermait le port de WireGuard. Un fichier de WireGuard présent mais illisible arrête tout AVANT de toucher aux règles.
# Les ports publiés par Docker (80, 443) ne passent pas par ufw ; ils sont listés ici pour que l'intention soit écrite.
set -euo pipefail

readonly WG_CONF=${WAQF_WG_CONF:-/etc/wireguard/wg0.conf}

die() {
	echo "waqf-firewall.sh : $*" >&2
	exit 1
}

wg_port=""
if [[ -e $WG_CONF ]]; then
	[[ -r $WG_CONF ]] || die "$WG_CONF illisible : pare-feu inchangé"
	# Première ligne ListenPort seulement (`q`), sans tube : rien à couper en route sous `pipefail`.
	wg_port=$(sed -n -E '/^[[:space:]]*ListenPort[[:space:]]*=/{s/^[[:space:]]*ListenPort[[:space:]]*=[[:space:]]*([0-9]{1,5})[[:space:]]*$/\1/p;q;}' "$WG_CONF")
	[[ $wg_port =~ ^[0-9]+$ ]] && ((10#$wg_port >= 1 && 10#$wg_port <= 65535)) ||
		die "ListenPort absent ou invalide dans $WG_CONF : pare-feu inchangé"
	wg_port=$((10#$wg_port))
fi

ufw --force reset >/dev/null
ufw default deny incoming >/dev/null
ufw default allow outgoing >/dev/null
if [[ -n $wg_port ]]; then
	ufw allow "$wg_port/udp" >/dev/null
	ufw allow in on wg0 to any port 22 proto tcp >/dev/null
	echo "pare-feu : WireGuard ($wg_port/udp) ouvert, SSH par wg0 seulement"
else
	ufw allow 22/tcp >/dev/null
	echo "pare-feu : pas de WireGuard ($WG_CONF absent), SSH ouvert sur 22/tcp"
fi
ufw allow 80/tcp >/dev/null
ufw allow 443/tcp >/dev/null
ufw --force enable >/dev/null
