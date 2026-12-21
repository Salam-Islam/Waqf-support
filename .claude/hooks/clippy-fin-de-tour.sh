#!/usr/bin/env bash
# Hook Stop : en fin de tour, lance clippy (comme `just clippy`) si du Rust a changé par rapport à origin/main.
# Silencieux si tout va bien. En cas d'erreur ou d'avertissement, sort en 2 avec les 40 premières lignes :
# Claude continue et corrige. Le même état du code n'est vérifié qu'une fois (empreinte dans target/).
# Premier passage à froid : environ 1 à 2 minutes ; ensuite quelques secondes. Ne remplace pas `just check`.
set -uo pipefail
command -v jq >/dev/null 2>&1 || exit 0
command -v cargo >/dev/null 2>&1 || exit 0
entree=$(cat)
# Déjà relancé par ce hook : ne pas boucler.
[ "$(printf '%s' "$entree" | jq -r '.stop_hook_active // false' 2>/dev/null)" = "true" ] && exit 0
# Dossier de travail de la session (champ cwd), sinon le dossier courant.
dossier=$(printf '%s' "$entree" | jq -r '.cwd // empty' 2>/dev/null)
[ -n "$dossier" ] && cd "$dossier" 2>/dev/null
racine=$(git rev-parse --show-toplevel 2>/dev/null) || exit 0
cd "$racine" || exit 0
base=$(git merge-base HEAD origin/main 2>/dev/null) || exit 0
filtre='\.rs$|(^|/)Cargo\.(toml|lock)$|(^|/)clippy\.toml$'
changes=$( { git diff --name-only "$base" -- ; git ls-files --others --exclude-standard; } 2>/dev/null | grep -E "$filtre" | sort -u)
[ -n "$changes" ] || exit 0
cible="${CARGO_TARGET_DIR:-$racine/target}"
mkdir -p "$cible" 2>/dev/null || exit 0
empreinte=$( { git rev-parse HEAD; git diff HEAD -- '*.rs' '*Cargo.toml' Cargo.lock '*clippy.toml'; printf '%s\n' "$changes" | while read -r f; do [ -f "$f" ] && git hash-object -- "$f"; done; } 2>/dev/null | git hash-object --stdin)
marque="$cible/.claude-clippy-ok"
[ -f "$marque" ] && [ "$(cat "$marque" 2>/dev/null)" = "$empreinte" ] && exit 0
if sortie=$(cargo clippy --workspace --all-targets --locked --message-format short --quiet -- -D warnings 2>&1); then
    printf '%s' "$empreinte" > "$marque"
    exit 0
fi
{
    echo "clippy (comme just clippy) échoue sur le code modifié ; à corriger avant de conclure :"
    printf '%s\n' "$sortie" | grep -vE '^\s*(Compiling|Checking|Finished|Blocking)' | head -n 40
} >&2
exit 2
