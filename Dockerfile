# Image de production de Waqf Support (P0-T9a1) : le binaire `app` seul, utilisateur non-root, ni shell ni gestionnaire
# de paquets. Images de base épinglées par digest, publiées depuis au moins 7 jours (Renovate propose les mises à jour).
# Construire : `just image` (construit puis lance les tests de l'image).

# Étape 1 : compilation, sur la même Debian (13, trixie) que l'image finale, pour la même glibc.
FROM docker.io/library/rust:1.100.0-trixie@sha256:e84068000361bf3d4a5ba2b7647f62893528b1eb9f847d7a23b493f5ce8ea254 AS build
WORKDIR /src
COPY . .
# La version de Rust de l'image doit être celle de rust-toolchain.toml. `RUSTUP_TOOLCHAIN` évite que rustup télécharge
# rustfmt et clippy, que ce fichier demande pour le développement et qui sont inutiles ici.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    channel="$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)" \
    && test "$channel" = "$RUST_VERSION" \
    && RUSTUP_TOOLCHAIN="$channel" cargo build --locked --release -p app \
    && cp target/release/app /app

# Étape 2 : exécution. distroless « cc » fournit la glibc, libgcc et les certificats racine ; rien d'autre.
# Digest publié le 25 nov. 2026 (20 h 54 UTC) : libzstd1 1.5.7+dfsg-1+deb13u1, corrige CVE-2026-124851 (HIGH, bloquée par Trivy).
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:29ee70762214fe8190cea04ef1c0a84a8365879e047ce8f911ae5a5ab2355fa2
COPY --from=build /app /usr/local/bin/app
# Utilisateur `nonroot` de distroless, en numérique (vérifiable sans lire /etc/passwd).
USER 65532:65532
EXPOSE 8080
# Configuration non secrète montée en lecture seule ; secrets en fichiers (CREDENTIALS_DIRECTORY), jamais dans l'image.
ENTRYPOINT ["/usr/local/bin/app"]
CMD ["/etc/waqf/config.toml"]
