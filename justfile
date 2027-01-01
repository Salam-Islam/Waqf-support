# Waqf Support : commandes du projet. `just` seul lance `just check`.
set shell := ["bash", "-euo", "pipefail", "-c"]

# Base de développement et de test (deploy/dev/compose.yaml) ; une variable d'environnement DATABASE_URL la remplace.
export DATABASE_URL := env("DATABASE_URL", "postgres://postgres@127.0.0.1:5432/waqf")
dev_compose := "docker compose -f deploy/dev/compose.yaml"
mail_compose := "docker compose -f deploy/dev/compose.mail.yaml"
# Nom local de l'image construite et testée par `just image` ; une variable d'environnement WAQF_IMAGE le remplace.
export WAQF_IMAGE := env("WAQF_IMAGE", "waqf-app:test")

default: check

# Vérification complète : doit être verte avant de déclarer une tâche finie.
check: fmt-check clippy test deny sqlx-check

fmt-check:
    cargo fmt --all --check

clippy:
    cargo clippy --workspace --all-targets --locked --quiet -- -D warnings

# Les tests de `store` utilisent une base jetable par test sur le PostgreSQL de dev, démarré au besoin.
# PART (CI) : « 1/2 » ne lance que la première moitié, « 2/2 » l'autre ; chaque test est dans une moitié et une seule.
test PART="": db-up db-roles
    cargo nextest run --workspace --locked --cargo-quiet {{ if PART == "" { "" } else { "--partition slice:" + PART } }}

# Rôles du cluster (0001, 0003) créés une fois, en série, par les vraies migrations sur une base jetable, avant les tests
# parallèles : sur un PostgreSQL neuf (CI), deux tests qui créent le même rôle en même temps échouaient au hasard
# (« role "audit_owner" does not exist »). Les migrations restent idempotentes pour les rôles déjà là.
db-roles:
    {{dev_compose}} exec -T postgres psql -qX -v ON_ERROR_STOP=1 -U postgres -d postgres -c 'DROP DATABASE IF EXISTS waqf_roles' -c 'CREATE DATABASE waqf_roles'
    for f in crates/store/migrations/*.sql; do {{dev_compose}} exec -T postgres psql -qX -v ON_ERROR_STOP=1 -1 -U postgres -d waqf_roles < "$f"; done
    {{dev_compose}} exec -T postgres psql -qX -v ON_ERROR_STOP=1 -U postgres -d postgres -c 'DROP DATABASE waqf_roles'

# Base de test plus rapide (CI) : ni fsync, ni attente du disque à la validation, ni pages complètes dans le journal. Chaque
# test crée sa base (copie de la base modèle, `testkit::db`) et la supprime : le disque était le goulot. Une panne de la machine peut alors corrompre le
# cluster ; réservé au PostgreSQL jetable de la CI (`just db-reset` remet les réglages d'origine en local), jamais au staging.
db-fast: db-up
    {{dev_compose}} exec -T postgres psql -qX -v ON_ERROR_STOP=1 -U postgres -d postgres -c 'ALTER SYSTEM SET fsync = off' -c 'ALTER SYSTEM SET synchronous_commit = off' -c 'ALTER SYSTEM SET full_page_writes = off' -c 'SELECT pg_reload_conf()'

# Tests d'une seule crate (plus rapide pendant le travail). Pour `store`, lancer `just db-up` avant.
test-crate name:
    cargo nextest run -p {{name}} --locked --cargo-quiet

deny:
    cargo deny --locked check

# Origine des actions de la CI : chaque SHA épinglé doit être le commit de la version écrite en commentaire, dans le dépôt
# officiel de l'action. Un SHA qui n'existe que dans un fork est donc refusé. Lecture par git, sans jeton.
# Le contrôle lit les workflows ligne par ligne. Il refuse donc d'abord tout ce qui permettrait à YAML de lire une clé `uses`
# qu'une ligne ne montre pas : fin de ligne autre que LF (CR, NEL, LS, PS), lettre échappée (`\x`, `\u`, `\U`), mot coupé par un `\` collé en fin de ligne.
# Ensuite, toute ligne hors commentaire qui contient « uses » (sans tenir compte de la casse) doit avoir la forme exacte
# `uses: action@SHA # vX.Y.Z`. Mêmes règles dans les tests `ac_p0_t9a_actions_pinned_by_sha` et `…_origin_rejects_odd_uses`.
actions-origin:
    #!/usr/bin/env bash
    set -euo pipefail
    export GIT_TERMINAL_PROMPT=0
    shopt -s nullglob
    files=(.github/workflows/*.yml .github/workflows/*.yaml)
    if [ "${#files[@]}" -eq 0 ]; then echo "actions-origin : aucun workflow trouvé" >&2; exit 1; fi
    if LC_ALL=C grep -qP '\r|\xC2[\x80-\x9F]|\xE2\x80[\xA8\xA9]' "${files[@]}"; then echo "actions-origin : seul LF peut finir une ligne dans un workflow (ni CR, ni fin de ligne Unicode)" >&2; exit 1; fi
    if grep -qE '\\[xuU]|(^|[^ ])\\$' "${files[@]}"; then echo "actions-origin : échappement de lettre ou barre oblique inverse collée en fin de ligne interdits dans un workflow" >&2; exit 1; fi
    pins=$(sed -n -E 's|^ *(- )?uses: ([A-Za-z0-9._/-]+)@([0-9a-f]{40}) # (v[0-9]+(\.[0-9]+)*)$|\2 \3 \4|p' "${files[@]}")
    total=$(grep -vhE '^ *#' "${files[@]}" | grep -ci uses || true)
    if [ -z "$pins" ] || [ "$(wc -l <<<"$pins")" != "$total" ]; then echo "actions-origin : une ligne uses n'a pas la forme attendue (uses: action@SHA # vX.Y.Z)" >&2; exit 1; fi
    status=0
    while read -r action sha tag; do
        repo=$(cut -d/ -f1,2 <<<"$action")
        if timeout 60 git ls-remote "https://github.com/$repo" "refs/tags/$tag" "refs/tags/$tag^{}" | awk -v t="refs/tags/$tag" -v s="$sha" '($2 == t || $2 == t "^{}") && $1 == s { found = 1 } END { exit !found }'; then
            echo "origine vérifiée : $action $tag"
        else
            echo "ORIGINE NON VÉRIFIÉE : $action@$sha n'est pas le commit de $tag dans github.com/$repo" >&2
            status=1
        fi
    done < <(sort -u <<<"$pins")
    exit "$status"

# Ignorée tant qu'aucune requête n'est vérifiée à la compilation (macros `query!`, attendues en P0-T5c).
sqlx-check:
    if grep -rqE 'query(_[a-z_]+)?!\(' crates; then cargo sqlx prepare --workspace --check; else echo "sqlx-check ignoré : aucune macro query! pour l'instant"; fi

# Installe les outils aux versions exactes de tools.toml (après avoir installé `just` lui-même).
install-tools:
    sed -E -n '/^\[/q; s/^([a-z-]+) = "([0-9.]+)"$/\1@\2/p' tools.toml | xargs cargo install --locked

# Preuves formelles (lent, plutôt en CI). Réussit tant qu'aucune preuve n'existe (K1 arrive en P0-T3).
kani:
    if grep -rq 'kani::proof' crates; then cargo kani --tests -p domain; else echo "kani : aucune preuve #[kani::proof] à vérifier pour l'instant"; fi

# Tests bout en bout (Playwright, Chromium) sur le vrai binaire et la base jetable `waqf_e2e` (démarre le PostgreSQL de dev). Installation (une fois, sans script npm) :
# `cd e2e && npm ci --ignore-scripts && npx playwright install chromium`.
e2e:
    cd e2e && npx playwright test --trace off

# Image de production (Dockerfile) puis ses tests : non-root, taille, pile de staging complète (profil nextest `image`, exclu de `just test`).
image:
    docker build -t "$WAQF_IMAGE" .
    cargo nextest run --locked -p testkit --profile image

# Cache des montages `--mount=type=cache` du Dockerfile (`target` et registre de Cargo de l'étape `build`), pour le job CI
# `image`, dont chaque runner part d'un BuildKit vide (3 min 30 de compilation). `image-cache-in` remplit ces montages depuis
# DIR avant `just image`, `image-cache-out` les recopie dans DIR après. Même image que l'étape `build`, même identifiant de
# montage (son chemin). Le paramètre NOW force BuildKit à rejouer la copie. Le job `publish` n'utilise jamais ce cache.
image-cache-in DIR:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p "{{DIR}}/target" "{{DIR}}/registry"
    from="$(sed -n 's/^FROM \(\S*\) AS build$/\1/p' Dockerfile)"
    printf '%s\n' "FROM $from" 'ARG NOW' \
        'RUN --mount=type=cache,target=/src/target --mount=type=cache,target=/usr/local/cargo/registry --mount=type=bind,target=/in : "$NOW" && cp -a /in/target/. /src/target/ && cp -a /in/registry/. /usr/local/cargo/registry/' \
        | docker build --quiet --build-arg "NOW=$(date +%s%N)" -f - "{{DIR}}" > /dev/null
    echo "cache de l'image restauré : $(du -sh "{{DIR}}" | cut -f1)"

image-cache-out DIR:
    #!/usr/bin/env bash
    set -euo pipefail
    rm -rf "{{DIR}}"; context="$(mktemp -d)"
    from="$(sed -n 's/^FROM \(\S*\) AS build$/\1/p' Dockerfile)"
    printf '%s\n' "FROM $from AS copy" 'ARG NOW' \
        'RUN --mount=type=cache,target=/src/target --mount=type=cache,target=/usr/local/cargo/registry : "$NOW" && mkdir /out && cp -a /src/target /usr/local/cargo/registry /out/' \
        'FROM scratch' 'COPY --from=copy /out /' \
        | docker build --quiet --build-arg "NOW=$(date +%s%N)" --output "type=local,dest={{DIR}}" -f - "$context"
    rmdir "$context"
    echo "cache de l'image sauvé : $(du -sh "{{DIR}}" | cut -f1)"

# Recettes prévues par CLAUDE.md, branchées par les tâches indiquées (`eval` : P6-T6).
# PostgreSQL 18 de dev (Docker), attend qu'il soit prêt. Sans effet s'il tourne déjà.
db-up:
    {{dev_compose}} up -d --wait

# Jeu de démonstration inventé (P1-T8, D6) dans la base de dev `waqf` migrée et sans conversation. Le script exige
# le réglage explicite `waqf.demo_seed=on` posé ici (le staging s'appelle aussi `waqf`) ; refusé sans lui.
demo-seed:
    {{dev_compose}} exec -T -e PGOPTIONS='-c waqf.demo_seed=on' postgres psql -qX -v ON_ERROR_STOP=1 -1 -U postgres -d waqf < deploy/dev/demo-seed.sql

# Efface toutes les données de dev (volume compris), puis redémarre une base vide.
db-reset:
    {{dev_compose}} down --volumes
    {{dev_compose}} up -d --wait

# Serveur IMAP de test (Dovecot, P1-T1b) et son autorité de test, régénérée dans target/dev-mail/tls (jamais commitée).
mail-up:
    #!/usr/bin/env bash
    set -euo pipefail
    # Régénérée à chaque fois : jamais une autorité ou un certificat périmés ou restaurés d'un cache (target/ en CI).
    tls=target/dev-mail/tls
    rm -rf "$tls" && mkdir -p "$tls"
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 -subj "/CN=Waqf test CA" \
        -keyout "$tls/ca.key" -out "$tls/ca.crt" 2>/dev/null
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=localhost" \
        -keyout "$tls/tls.key" -out "$tls/tls.csr" 2>/dev/null
    openssl x509 -req -in "$tls/tls.csr" -CA "$tls/ca.crt" -CAkey "$tls/ca.key" -CAcreateserial -days 30 \
        -extfile <(printf 'subjectAltName=DNS:localhost') -out "$tls/tls.crt" 2>/dev/null
    # Lisible par l'utilisateur du conteneur ; clé de test sans valeur hors de cette machine.
    chmod 0644 "$tls/tls.key"
    {{mail_compose}} up -d --wait --force-recreate

# Contrat d'`InboundMailSource` rejoué sur Dovecot (profil nextest `mail`, exclu de `just test`).
mail-test: mail-up
    cargo nextest run --locked --cargo-quiet -p mail --profile mail

# Exclusions de la mutation (raisons dans le commentaire de `mutants-diff`), communes à la liste et au vrai passage.
mutants_exclusions := '''--exclude crates/domain/src/proofs.rs --exclude-re 'crates/app/src/main\.rs:\d+:\d+: replace main -> ' --exclude-re 'replace \S*kani_\w+ -> ' '''

# Mutants du code Rust modifié depuis BASE, sans rien compiler (une ligne par mutant ; rien si aucun). ARGS : par exemple
# `--shard 1/4 --sharding round-robin`, pour la part d'un runner. Sert à `mutants-diff` et au job CI `mutants`.
mutants-list BASE="origin/main" *ARGS="":
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p target
    git diff "{{BASE}}...HEAD" -- 'crates/*.rs' ':!crates/*/tests/*' > target/mutants.diff
    if [ ! -s target/mutants.diff ]; then exit 0; fi
    cargo mutants --in-diff target/mutants.diff {{mutants_exclusions}} --list {{ARGS}}

# Témoin avant une mutation sans passage à blanc (P2-T22m, job CI `mutants`), mêmes arguments que `mutants-list`. Le code non
# muté de chaque crate à muter doit compiler seul (`-p`, comme pour ses mutants ; `check` compile tout ensemble), sinon chaque
# mutant serait « non viable » et le job vert. Puis un test sur une base neuve doit passer : base en panne, tout échouerait,
# et chaque mutant passerait pour détecté.
mutants-witness BASE="origin/main" *ARGS="":
    #!/usr/bin/env bash
    set -euo pipefail
    list="$({{just_executable()}} mutants-list "{{BASE}}" {{ARGS}})"
    crates="$(sed -nE 's|^crates/([^/]+)/.*|\1|p' <<<"$list" | sort -u)"
    if [ -z "$crates" ]; then echo "mutants-witness : aucune crate à muter" >&2; exit 1; fi
    for crate in $crates; do
        echo "témoin : $crate compile seule"
        cargo nextest run --locked --cargo-quiet --no-run -p "$crate"
    done
    cargo nextest run --locked --cargo-quiet -p store --test database

# Test de mutation sur le seul code Rust modifié depuis BASE (P2-T2a, job CI `mutants`) : cargo-mutants change le code
# exprès (`>` en `>=`, corps remplacé par `Ok(Default::default())`…) et rejoue les tests des crates touchées. Un mutant
# « manqué » (aucun test n'échoue) fait échouer la recette : il faut un test, ou une exclusion justifiée ici, en `--exclude`
# (pas de `.cargo/mutants.toml` : `.cargo/` ne garde que le délai de publication, test `ac_p0_t1_publish_age_three_days`).
# Exclu : `crates/domain/src/proofs.rs`, compilé seulement sous `cfg(kani)` (aucun `cargo test` ne le voit, ses mutants
# survivent toujours) ; ces preuves sont vérifiées par le job `kani`. Exclues pour la même raison : les aides `kani_*`
# (`#[cfg(kani)]`, par exemple `Graph::kani_unchecked`), qui n'existent que pour ces preuves. Exclu aussi : le remplacement du corps de `main` du binaire
# (`--exclude-re`), que seuls les tests de l'image et `e2e` exécutent (jobs `image` et `e2e`, pas ce job). Lent (une compilation par mutant) : en CI, pas dans une session. ARGS : `--in-place` en CI.
mutants-diff BASE="origin/main" *ARGS="":
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p target
    git diff "{{BASE}}...HEAD" -- 'crates/*.rs' ':!crates/*/tests/*' > target/mutants.diff
    if [ ! -s target/mutants.diff ]; then echo "mutants : aucun code Rust modifié depuis {{BASE}}"; exit 0; fi
    # Un diff Rust sans fonction à muter (constantes seules, comme les empreintes SRI) ne produit aucun bilan :
    # on le constate avec la même liste que le vrai passage (`mutants-list`, qui récrit le même diff), plutôt que de le confondre avec un échec.
    if [ -z "$({{just_executable()}} mutants-list "{{BASE}}" {{ARGS}})" ]; then
        echo "mutants : aucun mutant dans le code modifié depuis {{BASE}}"; exit 0
    fi
    {{just_executable()}} db-up db-roles
    status=0
    rm -rf target/mutants.out
    cargo mutants --in-diff target/mutants.diff --test-tool nextest {{mutants_exclusions}} --no-shuffle --output target {{ARGS}} || status=$?
    # Le code de sortie ne suffit pas : avec un délai dépassé ET un mutant manqué, cargo-mutants rend 3 (délai), pas 2.
    # La liste des manqués fait donc foi, quel que soit le code ; son absence est un échec, jamais un succès.
    if [ ! -f target/mutants.out/missed.txt ]; then
        echo "mutants : pas de bilan (code $status), voir target/mutants.out" >&2; [ "$status" -ne 0 ] && exit "$status"; exit 1
    fi
    if [ -s target/mutants.out/missed.txt ]; then
        echo "MUTANTS MANQUÉS (aucun test ne les détecte) :" >&2; cat target/mutants.out/missed.txt >&2; exit 2
    fi
    case "$status" in
        0) echo "mutants : tous les mutants du diff sont détectés par les tests" ;;
        3) echo "mutants : certains mutants bouclent (délai dépassé) ; détectés, mais à regarder" ;;
        *) echo "mutants : échec (code $status), voir target/mutants.out" >&2; exit "$status" ;;
    esac

# Mutation de tout un code, pas seulement d'un diff (P2-T2b, `mutation.yml` chaque semaine) : part des mutants détectés, comparée
# au seuil MIN en pour cent (TESTING §2). Un délai dépassé compte comme détecté ; un mutant qui ne compile pas ne compte pas. Les
# survivants sont affichés même au-dessus du seuil. ARGS : ce qu'on mute (`-p domain`, `-f <fichier>`), `--shard`, `--in-place`.
mutants-score MIN *ARGS="":
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p target
    rm -rf target/mutants.out
    status=0
    cargo mutants --test-tool nextest {{mutants_exclusions}} --no-shuffle --output target {{ARGS}} || status=$?
    # 0 : tous détectés ; 2 : des survivants ; 3 : des délais dépassés. Tout autre code (essais rouges sans mutant, erreur) est un échec.
    case "$status" in 0 | 2 | 3) ;; *) echo "mutants : échec (code $status)" >&2; exit "$status" ;; esac
    out=target/mutants.out
    killed="$(cat "$out/caught.txt" "$out/timeout.txt" | wc -l)"
    missed="$(wc -l < "$out/missed.txt")"
    if [ "$killed" -eq 0 ]; then echo "mutants : aucun mutant détecté, rien n'est prouvé" >&2; exit 1; fi
    if [ "$missed" -gt 0 ]; then echo "Survivants :"; cat "$out/missed.txt"; fi
    echo "mutants : $killed détectés, $missed survivants, soit $((100 * killed / (killed + missed))) % (seuil {{MIN}} %) ; dont $(wc -l < "$out/timeout.txt") par délai dépassé"
    [ $((100 * killed)) -ge $(({{MIN}} * (killed + missed))) ] || { echo "mutants : sous le seuil" >&2; exit 2; }

# Rejoue exactement le scénario de simulation d'une graine (P2-T1b, VERIFICATION §4) ; échoue si un invariant est violé.
sim SEED="1":
    cargo run -q -p sim --example sim -- {{SEED}}

# Rejoue des graines sur le vrai code et un vrai PostgreSQL, comparées au modèle (P2-T1c1) : `just sim-pg 1-1000`, environ
# 3 à 5 s par graine. Sert aussi à rejouer une seule graine : `just sim-pg 12`.
sim-pg SEEDS="1-60":
    SIM_PG_SEEDS={{SEEDS}} cargo test -q -p sim --test postgres -- --nocapture ac_p2_t1_pg_seeds_match_model

# Remet `fuzz/Cargo.lock` aux versions exactes de la production (`Cargo.lock`) ; seules les crates propres au fuzzing
# (libfuzzer-sys et ce qu'elle tire) gardent la leur. Lancé par `just fuzz` : on ne teste jamais d'autres versions que
# celles qui tournent, même juste après une mise à jour de Renovate. `--locked` ensuite : rien ne bouge à la compilation.
fuzz-lock:
    mkdir -p target
    { cat Cargo.lock; awk 'BEGIN { RS = ""; ORS = "\n\n" } FNR == 1 { file++ } { match($0, /name = "[^"]*"/); name = substr($0, RSTART, RLENGTH) } file == 1 { known[name] = 1; next } /^\[\[package\]\]/ && !(name in known)' Cargo.lock fuzz/Cargo.lock; } > target/fuzz.lock
    cp target/fuzz.lock fuzz/Cargo.lock
    cd fuzz && cargo metadata --format-version 1 > /dev/null && cargo metadata --locked --format-version 1 > /dev/null

# Fuzzing d'une cible (P2-T3, TESTING §7) : email, html, search, reply_token ou article_html, 60 s par défaut. Outil : `cargo install
# --locked cargo-fuzz@<version de tools.toml>`. Départ : corpus versionné et fixtures, jamais modifiés ; les entrées
# trouvées vont dans `fuzz/target/corpus`, un échec dans `fuzz/artifacts/<cible>` (non versionnés).
# Sur GitHub (dépôt public), l'entrée fautive et le message d'échec ne sont PAS montrés : ils livreraient une faille prête à
# l'emploi. Le journal donne la cible, la graine et l'empreinte ; on retrouve le cas en local avec `FUZZ_SEED=<graine>`.
[positional-arguments]
fuzz TARGET SECONDS="60": fuzz-lock
    #!/usr/bin/env bash
    # Cible et durée arrivent en arguments (`$1`, `$2`), jamais collées dans le script.
    set -euo pipefail
    target="$1" seconds="$2"
    case "$target" in email | html | search | reply_token | article_html) ;; *) echo "cible inconnue" >&2; exit 2 ;; esac
    [[ "$seconds" =~ ^[1-9][0-9]*$ ]] || { echo "durée attendue : un nombre de secondes" >&2; exit 2; }
    seed="${FUZZ_SEED:-$((RANDOM * 32768 + RANDOM + 1))}"
    seeds=("corpus/$target")
    case "$target" in email) seeds+=(../fixtures/mail) ;; html) seeds+=(../fixtures/mail/html) ;; esac
    cd fuzz
    mkdir -p "target/corpus/$target" "artifacts/$target"
    cargo fuzz build "$target"
    before="$(ls -A "artifacts/$target")"
    run=(cargo fuzz run "$target" "target/corpus/$target" "${seeds[@]}" -- -max_total_time="$seconds" -seed="$seed" -max_len=16384 -timeout=25 -rss_limit_mb=2048 -print_final_stats=1)
    echo "fuzz $target : $seconds s, graine $seed"
    if [ -z "${GITHUB_ACTIONS:-}" ]; then "${run[@]}"; exit; fi
    code=0
    "${run[@]}" > target/fuzz.log 2>&1 || code=$?
    if [ "$code" -eq 0 ]; then
        grep -E '^stat::(number_of_executed_units|peak_rss_mb)' target/fuzz.log
        echo "fuzz $target : rien trouvé"; exit 0
    fi
    found=0
    for file in "artifacts/$target"/*; do
        if [ -f "$file" ] && ! grep -qxF "$(basename "$file")" <<<"$before"; then
            found=1; echo "empreinte SHA-256 : $(sha256sum < "$file" | cut -d' ' -f1)"
        fi
    done
    if [ "$found" -eq 1 ]; then
        echo "::error::fuzz $target : cas trouvé (graine $seed). Contenu non publié : reproduire en local, TESTING §7."
    else
        echo "::error::fuzz $target : erreur d'outil, aucun cas trouvé (code de sortie $code, graine $seed). Relancer en local pour lire le message."
    fi
    exit 1
