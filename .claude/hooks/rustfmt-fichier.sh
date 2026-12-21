#!/usr/bin/env bash
# Hook PostToolUse (Edit|Write|MultiEdit) : formate le fichier Rust qui vient d'être modifié.
# Silencieux si tout va bien (Claude ne voit rien). En cas d'erreur de syntaxe, sort en 2 avec un message court :
# Claude le reçoit et corrige. Si un outil manque (autre machine), ne bloque rien.
set -uo pipefail
command -v jq >/dev/null 2>&1 || exit 0
command -v rustfmt >/dev/null 2>&1 || exit 0
fichier=$(jq -r '.tool_input.file_path // empty' 2>/dev/null) || exit 0
case "$fichier" in *.rs) ;; *) exit 0 ;; esac
[ -f "$fichier" ] || exit 0
# rustfmt lit rustfmt.toml (édition 2024, largeur 120) en remontant depuis le fichier.
if ! sortie=$(rustfmt --edition 2024 "$fichier" 2>&1); then
    printf 'rustfmt refuse %s (erreur de syntaxe ?) :\n%s\n' "$fichier" "$(printf '%s\n' "$sortie" | head -n 20)" >&2
    exit 2
fi
exit 0
