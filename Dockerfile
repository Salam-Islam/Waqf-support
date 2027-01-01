# Image de production de Waqf Support (P0-T9a1) : les binaires `app`, `render` et `relay`, utilisateur non-root, ni shell ni gestionnaire
# de paquets. Images de base épinglées par digest, publiées depuis au moins 3 jours (Renovate propose les mises à jour).
# Construire : `just image` (construit puis lance les tests de l'image).

# Étape 1 : compilation, sur la même Debian (13, trixie) que l'image finale, pour la même glibc.
FROM docker.io/library/rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f AS build
WORKDIR /src
COPY . .
# La version de Rust de l'image doit être celle de rust-toolchain.toml. `RUSTUP_TOOLCHAIN` évite que rustup télécharge
# rustfmt et clippy, que ce fichier demande pour le développement et qui sont inutiles ici.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    channel="$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)" \
    && test "$channel" = "$RUST_VERSION" \
    && RUSTUP_TOOLCHAIN="$channel" cargo build --locked --release -p app -p render -p relay \
    && cp target/release/app /app && cp target/release/render /render && cp target/release/relay /relay

# Étape 2 : exécution. distroless « cc » fournit la glibc, libgcc et les certificats racine ; rien d'autre.
# Épinglée par digest ; Renovate propose le suivant, et le scan Trivy bloquant du job publish (sans exception) dit s'il est sain.
# Digest du 13 déc. 2026 : libc6 2.41-12+deb13u6, corrige CVE-2026-136270 (HIGH).
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY --from=build /app /usr/local/bin/app
# Le service `render` (copie reconstruite des images, P1-T7b2) est le même dépôt et la même image : un seul digest signé ;
# compose le lance avec `entrypoint`, sans réseau ni secret.
COPY --from=build /render /usr/local/bin/render
# Le relais vers les services d'IA (P6-T11c2, option de la pile), lancé de même dans son propre conteneur.
COPY --from=build /relay /usr/local/bin/relay
# Version donnée par la CI (P2-T51, deploy/version.sh), montrée dans les réglages ; vide pour une construction à la main.
# Après les copies : elle change à chaque commit et n'ajoute aucune couche.
ARG WAQF_VERSION=""
ENV WAQF_VERSION=$WAQF_VERSION
# Utilisateur `nonroot` de distroless, en numérique (vérifiable sans lire /etc/passwd).
USER 65532:65532
EXPOSE 8080
# Configuration non secrète montée en lecture seule ; secrets en fichiers (CREDENTIALS_DIRECTORY), jamais dans l'image.
ENTRYPOINT ["/usr/local/bin/app"]
CMD ["/etc/waqf/config.toml"]
