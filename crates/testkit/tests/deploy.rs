//! `deploy/stack/deploy.sh` (P0-T9b3), sans réseau ni vraie signature : `cosign`, `docker`, `curl` et `sleep` sont
//! remplacés par des scripts qui notent leurs arguments. Le script n'accepte qu'un digest, vérifie la signature et
//! l'attestation SBOM avant toute commande Docker, et revient au digest précédent si les tests de fumée échouent.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

const IDENTITY: &str = "https://github.com/Salam-Islam/Waqf-support/.github/workflows/ci.yml@refs/heads/main";
const ISSUER: &str = "https://token.actions.githubusercontent.com";

fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

/// Dossier jetable : `bin/` (outils simulés), `state/` (digest en service), `blobs/` (brut des emails), `calls.log` (appels notés).
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-deploy-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir_all(dir.join("state"))?;
        fs::create_dir_all(dir.join("blobs"))?;
        // Chaque outil note son nom, le digest exporté et ses arguments. `cosign` échoue sur la sous-commande
        // nommée par FAKE_COSIGN_FAIL ; `docker … exec` répond « ready » et `curl` « ok » seulement pour le digest FAKE_HEALTHY.
        let log = dir.join("calls.log");
        let tools = [
            ("cosign", "[ \"$1\" != \"${FAKE_COSIGN_FAIL:-}\" ]"),
            // `/readyz` n'est plus public (relecture P0, B9) : lu dans le conteneur Caddy, sur le réseau interne.
            (
                "docker",
                "echo \"docker-env config=${WAQF_CONFIG_SHA:-} caddyfile=${WAQF_CADDYFILE_SHA:-} av=${WAQF_ANTIVIRUS_SHA:-}\" >> \"$(dirname \"$0\")/../calls.log\"; case \"$*\" in *\"${FAKE_DOCKER_FAIL:-aucune}\") exit 1;; 'volume inspect '*) [ \"$3\" = \"${FAKE_VOLUME:-$3}\" ] || exit 1;; 'inspect '*) echo x >> \"$(dirname \"$0\")/../seen\"; if [ \"${FAKE_RELAY:-}\" = boucle ]; then echo \"running $(wc -l < \"$(dirname \"$0\")/../seen\")\"; else echo \"${FAKE_RELAY:-running 0}\"; fi;; 'ps '*) [ -z \"${FAKE_POSTGRES:-}\" ] || echo cid123;; *psql*) cat \"$(dirname \"$0\")/../schema\";; *' run --rm migrate') [ -z \"${FAKE_MIGRATE:-}\" ] || echo 200 > \"$(dirname \"$0\")/../schema\";; *' exec '*) [ \"$WAQF_APP_DIGEST\" = \"${FAKE_HEALTHY:-}\" ] && printf ready;; esac; true",
            ),
            ("curl", "if [ \"$WAQF_APP_DIGEST\" = \"${FAKE_HEALTHY:-}\" ]; then printf ok; fi"),
            ("sleep", "true"),
            // Filtre de sortie du courrier (P0-T9c4) : actif ici ; son absence est testée dans `egress.rs`.
            ("systemctl", "true"),
        ];
        // Le script est copié à côté d'un faux `backup.sh` (G10) : il note son appel et son dossier, et échoue si FAKE_BACKUP_FAIL est posé.
        fs::create_dir_all(dir.join("scripts"))?;
        let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack/deploy.sh");
        fs::copy(real, dir.join("scripts/deploy.sh"))?;
        // La configuration lue par défaut (celle du dossier du script) : sans adresse d'empreinte d'audit.
        fs::write(dir.join("scripts/config.toml"), "log_level = \"info\"\n")?;
        fs::create_dir_all(dir.join("scripts/antivirus"))?;
        for conf in ["clamd.conf", "freshclam.conf"] {
            fs::write(dir.join("scripts/antivirus").join(conf), "LogTime no\n")?;
        }
        fs::write(dir.join("scripts/Caddyfile"), "{$WAQF_DOMAIN} {\n}\n")?;
        let backup = format!(
            "#!/bin/sh\necho \"backup $* backups=${{WAQF_BACKUPS:-}}\" >> '{}'\n[ ! -d \"$WAQF_BACKUPS\" ] || echo x > \"$WAQF_BACKUPS/$FAKE_DUMP\"\n[ -z \"${{FAKE_BACKUP_FAIL:-}}\" ]\n",
            log.display()
        );
        fs::write(dir.join("scripts/backup.sh"), backup)?;
        fs::set_permissions(dir.join("scripts/backup.sh"), fs::Permissions::from_mode(0o755))?;
        for (tool, body) in tools {
            let script =
                format!("#!/bin/sh\necho \"{tool} digest=${{WAQF_APP_DIGEST:-}} $*\" >> '{}'\n{body}\n", log.display());
            let path = dir.join("bin").join(tool);
            fs::write(&path, script)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        Ok(Self(dir))
    }

    fn run(&self, arg: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        let script = self.0.join("scripts/deploy.sh");
        let path = format!("{}:/usr/bin:/bin", self.0.join("bin").display());
        let out = Command::new("bash")
            .arg(script)
            .arg(arg)
            .env_clear()
            .env("PATH", path)
            .env("WAQF_STATE", self.0.join("state"))
            .env("WAQF_DOMAIN", "staging.example.org")
            .env("WAQF_BLOBS", self.0.join("blobs"))
            .envs(env.iter().copied())
            .output()?;
        Ok(out)
    }

    /// Comme `run`, mais pendant qu'une autre livraison tient le verrou du dossier d'état (`flock`, P2-T22a).
    fn run_while_locked(&self, arg: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        let path = format!("{}:/usr/bin:/bin", self.0.join("bin").display());
        let out = Command::new("flock")
            .arg(self.0.join("state/deploy.lock"))
            .arg("bash")
            .arg(self.0.join("scripts/deploy.sh"))
            .arg(arg)
            .env_clear()
            .env("PATH", path)
            .env("WAQF_STATE", self.0.join("state"))
            .env("WAQF_DOMAIN", "staging.example.org")
            .env("WAQF_BLOBS", self.0.join("blobs"))
            .envs(env.iter().copied())
            .output()?;
        Ok(out)
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.0.join("calls.log")).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    fn current(&self) -> Option<String> {
        fs::read_to_string(self.0.join("state/current-digest")).ok().map(|d| d.trim().to_owned())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ac_p0_t9b_deploy_refuses_unsigned_image() -> TestResult {
    // Jamais une étiquette ni une référence complète : un digest sha256, rien d'autre.
    let sandbox = Sandbox::new("refuse")?;
    let short = format!("sha256:{}", "a".repeat(63));
    let upper = format!("sha256:{}", "A".repeat(64));
    let full = format!("ghcr.io/salam-islam/waqf-support@{}", digest('a'));
    for bad in ["latest", "ghcr.io/salam-islam/waqf-support:latest", &short, &upper, &full, ""] {
        assert!(!sandbox.run(bad, &[])?.status.success(), "accepté : {bad:?}");
    }
    assert!(sandbox.calls().is_empty(), "aucun outil appelé avant la validation : {:?}", sandbox.calls());

    // Signature ou attestation SBOM invalide : arrêt avant toute commande Docker, digest en service inchangé.
    for failing in ["verify", "verify-attestation"] {
        let sandbox = Sandbox::new(failing)?;
        let out = sandbox.run(&digest('b'), &[("FAKE_COSIGN_FAIL", failing), ("FAKE_HEALTHY", &digest('b'))])?;
        assert!(!out.status.success(), "{failing} en échec mais déploiement accepté");
        let calls = sandbox.calls();
        assert!(calls.iter().all(|c| c.starts_with("cosign ")), "{failing} : {calls:?}");
        assert_eq!(sandbox.current(), None);
    }

    // Les deux vérifications portent sur le digest, avec l'identité exacte du workflow et l'émetteur OIDC de GitHub.
    let sandbox = Sandbox::new("verify")?;
    assert!(sandbox.run(&digest('c'), &[("FAKE_HEALTHY", &digest('c'))])?.status.success());
    let calls = sandbox.calls();
    let reference = format!("ghcr.io/salam-islam/waqf-support@{}", digest('c'));
    let tail = format!("--certificate-identity {IDENTITY} --certificate-oidc-issuer {ISSUER}");
    assert!(calls.contains(&format!("cosign digest= verify {reference} {tail}")), "{calls:?}");
    assert!(
        calls.contains(&format!("cosign digest= verify-attestation --type cyclonedx {reference} {tail}")),
        "{calls:?}"
    );
    Ok(())
}

#[test]
fn ac_p0_t9b_deploy_refuses_without_blobs() -> TestResult {
    // Audit du 7 déc. 2026 (O1) : sans le dossier du brut des emails, arrêt avant toute vérification et toute commande Docker.
    let sandbox = Sandbox::new("blobs")?;
    let missing = sandbox.0.join("absent");
    let missing = missing.to_str().ok_or("chemin non UTF-8")?;
    for blobs in [missing, ""] {
        let out = sandbox.run(&digest('d'), &[("WAQF_BLOBS", blobs), ("FAKE_HEALTHY", &digest('d'))])?;
        assert!(!out.status.success(), "déploiement accepté sans dossier du brut : {blobs:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("WAQF_BLOBS"), "message sans le nom de la variable");
    }
    assert!(sandbox.calls().is_empty(), "aucun outil appelé : {:?}", sandbox.calls());
    assert_eq!(sandbox.current(), None);
    Ok(())
}

#[test]
fn ac_p0_t9b_deploy_records_digest_after_smoke() -> TestResult {
    let sandbox = Sandbox::new("ok")?;
    let new = digest('d');
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &new)])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(sandbox.current(), Some(new.clone()), "digest en service noté après les tests de fumée");
    // Ordre : vérifications, image tirée, migrations, démarrage, tests de fumée par Caddy sur la machine locale.
    let docker: Vec<String> = sandbox.calls().into_iter().filter(|c| c.starts_with("docker ")).collect();
    let position = |step: &str| docker.iter().position(|c| c.contains(step));
    let order = [
        position("pull"),
        position("run --rm migrate"),
        position("run --rm read-only-role"),
        position("up --detach --wait app"),
    ];
    assert!(order.iter().all(Option::is_some) && order.is_sorted(), "{docker:?}");
    assert!(docker.iter().all(|c| c.contains("compose") && c.contains(&format!("digest={new}"))), "{docker:?}");
    // Relecture de sécurité de P0 (B9) : `/readyz` lu dans le conteneur Caddy sur le réseau interne ; de l'extérieur,
    // `/healthz` seulement, par le Caddy de cette machine (TLS compris).
    let ready = format!("docker digest={new} compose --project-directory");
    let exec = docker.iter().find(|c| c.contains(" exec ")).ok_or("aucun exec")?;
    assert!(
        exec.starts_with(&ready) && exec.ends_with("exec -T caddy wget -q -T 2 -O- http://app:8080/readyz"),
        "{exec}"
    );
    let curl = sandbox.calls().into_iter().find(|c| c.starts_with("curl ")).unwrap_or_default();
    assert!(curl.contains("--resolve staging.example.org:443:127.0.0.1"), "{curl}");
    assert!(curl.contains("https://staging.example.org/healthz"), "{curl}");
    assert!(
        !sandbox.calls().iter().any(|c| c.starts_with("curl ") && c.contains("/readyz")),
        "/readyz n'est pas public"
    );
    Ok(())
}

/// P2-T54j : le rôle de lecture reçoit son mot de passe à chaque livraison, avant le démarrage de l'application, donc aussi
/// à la première et à la mise à jour d'un serveur qui ne l'avait pas. En échec, la version en service ne bouge pas.
#[test]
fn ac_p2_t54_deploy_gives_the_read_only_role_its_password() -> TestResult {
    let sandbox = Sandbox::new("read-role")?;
    let (previous, new) = (digest('7'), digest('8'));
    fs::write(sandbox.0.join("state/current-digest"), format!("{previous}\n"))?;
    let docker = sandbox.0.join("bin/docker");
    let failing =
        fs::read_to_string(&docker)?.replace("case \"$*\" in", "case \"$*\" in *' run --rm read-only-role') exit 1;;");
    fs::write(&docker, failing)?;
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &new)])?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && stderr.contains("rôle de lecture seule"), "{stderr}");
    let calls = sandbox.calls();
    assert!(calls.iter().any(|c| c.ends_with(" run --rm read-only-role")), "{calls:?}");
    assert!(!calls.iter().any(|c| c.contains("app caddy render")), "rien n'est démarré : {calls:?}");
    assert_eq!(sandbox.current(), Some(previous));
    Ok(())
}

#[test]
fn ac_p0_t9b_deploy_rolls_back_on_failed_smoke() -> TestResult {
    let sandbox = Sandbox::new("rollback")?;
    let (previous, new) = (digest('e'), digest('f'));
    fs::write(sandbox.0.join("state/current-digest"), format!("{previous}\n"))?;
    // La nouvelle version ne répond jamais « ready » ; l'ancienne, si.
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &previous)])?;
    assert!(!out.status.success(), "tests de fumée en échec : le déploiement doit échouer");
    let ups: Vec<String> = sandbox.calls().into_iter().filter(|c| c.contains(" up ")).collect();
    assert_eq!(ups.len(), 2, "démarrage puis retour arrière : {ups:?}");
    assert!(ups.first().is_some_and(|c| c.contains(&format!("digest={new}"))), "{ups:?}");
    assert!(ups.last().is_some_and(|c| c.contains(&format!("digest={previous}"))), "{ups:?}");
    assert_eq!(sandbox.current(), Some(previous), "le digest en service reste l'ancien");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("version précédente rétablie"), "{stderr}");

    // Sans version précédente (premier déploiement) : échec clair, rien de noté.
    let first = Sandbox::new("first")?;
    assert!(!first.run(&new, &[])?.status.success());
    assert_eq!(first.current(), None);
    Ok(())
}

/// P1-T7b2 : le service `render` tourne avec l'image de `app`. Une livraison qui ne le démarre pas le laisse absent
/// (première fois) ou sur l'ancienne image ; un retour arrière aussi. Les deux démarrages le nomment donc.
#[test]
fn ac_p1_t7_deploy_starts_render_with_app() -> TestResult {
    let sandbox = Sandbox::new("render")?;
    let (previous, new) = (digest('a'), digest('b'));
    fs::write(sandbox.0.join("state/current-digest"), format!("{previous}\n"))?;
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &previous)])?;
    assert!(!out.status.success(), "tests de fumée en échec : retour arrière attendu");
    let ups: Vec<String> = sandbox.calls().into_iter().filter(|c| c.contains(" up ")).collect();
    assert_eq!(ups.len(), 2, "démarrage puis retour arrière : {ups:?}");
    for (up, digest) in ups.iter().zip([&new, &previous]) {
        assert!(up.contains(&format!("digest={digest}")), "{up}");
        assert!(up.ends_with("up --detach --wait app caddy render"), "render absent du démarrage : {up}");
    }
    Ok(())
}

/// Audit du 9 déc. 2026 (G10) : le retour arrière remet l'ancienne image, jamais l'ancien schéma. Dès qu'une base
/// existe, elle est démarrée puis sauvegardée juste avant la migration ; si la sauvegarde échoue, rien n'est migré ni démarré.
#[test]
fn ac_p0_t9b_deploy_backs_up_before_migrate() -> TestResult {
    let sandbox = Sandbox::new("backup-order")?;
    let (previous, new) = (digest('1'), digest('2'));
    fs::write(sandbox.0.join("state/current-digest"), format!("{previous}\n"))?;
    let env = [("FAKE_HEALTHY", new.as_str()), ("FAKE_POSTGRES", "1"), ("WAQF_BACKUPS", "/tmp/sauvegardes-test")];
    let out = sandbox.run(&new, &env)?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let calls = sandbox.calls();
    let position = |step: &str| calls.iter().position(|c| c.contains(step));
    let order = [
        position("pull"),
        position("up --detach --wait --no-recreate postgres"),
        position("backup --before-migration backups=/tmp/sauvegardes-test"),
        position("run --rm migrate"),
    ];
    assert!(
        order.iter().all(Option::is_some) && order.is_sorted(),
        "pull, base démarrée, sauvegarde, migrate attendus dans l'ordre : {calls:?}"
    );

    // Sans WAQF_BACKUPS dans l'environnement : le dossier posé par setup-server.sh.
    let sandbox = Sandbox::new("backup-default")?;
    fs::write(sandbox.0.join("state/current-digest"), format!("{previous}\n"))?;
    assert!(sandbox.run(&new, &[("FAKE_HEALTHY", &new), ("FAKE_POSTGRES", "1")])?.status.success());
    let wanted = "backup --before-migration backups=/srv/waqf/backups".to_owned();
    assert!(sandbox.calls().contains(&wanted), "{:?}", sandbox.calls());
    Ok(())
}

#[test]
fn ac_p0_t9b_deploy_refuses_when_backup_fails() -> TestResult {
    let sandbox = Sandbox::new("backup-fails")?;
    let (previous, new) = (digest('3'), digest('4'));
    fs::write(sandbox.0.join("state/current-digest"), format!("{previous}\n"))?;
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &new), ("FAKE_POSTGRES", "1"), ("FAKE_BACKUP_FAIL", "1")])?;
    assert!(!out.status.success(), "sauvegarde en échec : le déploiement doit échouer");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("sauvegarde avant migration en échec, version en service inchangée"), "{stderr}");
    let calls = sandbox.calls();
    assert!(calls.iter().any(|c| c.starts_with("backup ")), "{calls:?}");
    assert!(
        !calls.iter().any(|c| c.contains("migrate") || c.contains("app caddy render")),
        "ni migration ni démarrage de l'application : {calls:?}"
    );
    assert_eq!(sandbox.current(), Some(previous), "digest en service inchangé");
    Ok(())
}

/// Une étape ratée arrête la livraison là : ni migration sans image, ni démarrage sur une base à moitié migrée. La version en
/// service n'est pas touchée et reste notée.
#[test]
fn ac_p0_t9b_deploy_stops_at_the_failed_step() -> TestResult {
    let (previous, new) = (digest('5'), digest('6'));
    for (failing, reason, never) in [
        ("pull app", "image non tirée", "backup "),
        ("--no-recreate postgres", "base non démarrée", "backup "),
        ("run --rm migrate", "migrations en échec", "app caddy render"),
    ] {
        let sandbox = Sandbox::new(&format!("step-{}", failing.len()))?;
        fs::write(sandbox.0.join("state/current-digest"), format!("{previous}\n"))?;
        let env = [("FAKE_HEALTHY", new.as_str()), ("FAKE_POSTGRES", "1"), ("FAKE_DOCKER_FAIL", failing)];
        let out = sandbox.run(&new, &env)?;
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && said.contains(reason), "{failing} : {said}");
        assert!(said.contains("version en service inchangée"), "{failing} : {said}");
        let calls = sandbox.calls();
        assert!(calls.iter().any(|c| c.ends_with(failing)), "{failing} : {calls:?}");
        assert!(!calls.iter().any(|c| c.contains(never) || c.contains("app caddy render")), "{failing} : {calls:?}");
        assert_eq!(sandbox.current(), Some(previous.clone()), "{failing}");
    }
    Ok(())
}

/// La sauvegarde se décide sur l'état réel : une base existe sans digest noté (première livraison dont les tests de
/// fumée ont échoué, fichier d'état perdu ou `WAQF_STATE` faux) : elle est sauvegardée quand même, et un échec arrête tout.
#[test]
fn ac_p0_t9b_deploy_backs_up_existing_base_without_recorded_digest() -> TestResult {
    let sandbox = Sandbox::new("backup-no-digest")?;
    let new = digest('6');
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &new), ("FAKE_POSTGRES", "1"), ("FAKE_BACKUP_FAIL", "1")])?;
    assert!(!out.status.success(), "base existante non sauvegardée : refus attendu");
    assert!(!sandbox.calls().iter().any(|c| c.contains("migrate")), "{:?}", sandbox.calls());
    Ok(())
}

#[test]
fn ac_p0_t9b_deploy_without_any_base_skips_backup() -> TestResult {
    let sandbox = Sandbox::new("backup-first")?;
    let new = digest('5');
    // Aucun conteneur PostgreSQL : rien à sauvegarder, même un faux `backup.sh` qui échouerait ne gêne pas.
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &new), ("FAKE_BACKUP_FAIL", "1")])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!sandbox.calls().iter().any(|c| c.starts_with("backup ")), "{:?}", sandbox.calls());
    assert!(String::from_utf8_lossy(&out.stderr).contains("aucune base encore créée"), "ligne d'information");
    assert_eq!(sandbox.current(), Some(new));
    Ok(())
}

/// P2-T18 : l'option de l'empreinte d'audit entre dans la pile si, et seulement si, la configuration règle
/// `audit_anchor_to` : un seul réglage, donc jamais une adresse sans le secret qu'elle exige. L'option est alors dans
/// toutes les commandes, retour arrière compris. Une configuration illisible est refusée avant Docker.
#[test]
fn ac_p2_t18_deploy_adds_the_audit_overlay_only_when_asked() -> TestResult {
    let (previous, new) = (digest('e'), digest('d'));
    let composed = |sandbox: &Sandbox| -> Vec<String> {
        sandbox.calls().into_iter().filter(|c| c.starts_with("docker ") && c.contains(" compose ")).collect()
    };
    let config = |sandbox: &Sandbox, text: &str| -> Result<String, Box<dyn Error>> {
        let path = sandbox.0.join("config.toml");
        fs::write(&path, text)?;
        Ok(path.display().to_string())
    };
    // Adresse absente, ou seulement en commentaire : la pile ordinaire.
    let plain = Sandbox::new("audit-off")?;
    let path = config(&plain, "log_level = \"info\"\n# audit_anchor_to = \"garde@example.net\"\n")?;
    assert!(plain.run(&new, &[("FAKE_HEALTHY", &new), ("WAQF_CONFIG", &path)])?.status.success());
    assert!(!composed(&plain).is_empty() && composed(&plain).iter().all(|c| !c.contains("compose.audit.yaml")));

    // Adresse réglée : l'option est dans chaque commande, y compris quand la livraison échoue et revient en arrière.
    let with = Sandbox::new("audit-on")?;
    let path = config(&with, "log_level = \"info\"\n  audit_anchor_to = \"garde@example.net\"\n")?;
    fs::write(with.0.join("state/current-digest"), format!("{previous}\n"))?;
    let out = with.run(&new, &[("FAKE_HEALTHY", &previous), ("WAQF_CONFIG", &path)])?;
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("version précédente rétablie"));
    let calls = composed(&with);
    assert_eq!(calls.iter().filter(|c| c.contains(" up --detach --wait app")).count(), 2, "{calls:?}");
    assert!(calls.iter().all(|c| c.contains("/compose.yaml --file ")), "{calls:?}");
    assert!(calls.iter().all(|c| c.contains("/compose.audit.yaml ")), "{calls:?}");

    let unreadable = Sandbox::new("audit-noconfig")?;
    let missing = unreadable.0.join("absente.toml").display().to_string();
    let out = unreadable.run(&new, &[("FAKE_HEALTHY", &new), ("WAQF_CONFIG", &missing)])?;
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("configuration illisible"));
    assert!(!unreadable.calls().iter().any(|c| c.starts_with("docker ")), "refusé avant toute commande Docker");
    Ok(())
}

/// P1-T7c2 : `clamd_socket` dans la configuration ajoute l'antivirus à toutes les commandes. Il démarre après un succès, et sa
/// panne n'annule pas la livraison. Sans filtre de sortie pour son pont, rien n'est livré.
#[test]
fn ac_p1_t7_deploy_adds_the_antivirus_only_when_asked() -> TestResult {
    let (previous, new) = (digest('e'), digest('d'));
    let prepared = |name: &str, text: &str, bridges: &str| -> Result<(Sandbox, String, String), Box<dyn Error>> {
        let sandbox = Sandbox::new(name)?;
        let (config, egress) = (sandbox.0.join("config.toml"), sandbox.0.join("ponts"));
        fs::write(&config, text)?;
        fs::write(&egress, bridges)?;
        Ok((sandbox, config.display().to_string(), egress.display().to_string()))
    };
    let started = |s: &Sandbox| s.calls().iter().filter(|c| c.ends_with(" up --detach clamd freshclam")).count();
    let on = "clamd_socket = \"/run/waqf-clamd/clamd.sock\"\n";

    let (off, config, egress) = prepared("av-off", &format!("# {on}"), "waqf-mail\n")?;
    assert!(
        off.run(&new, &[("FAKE_HEALTHY", &new), ("WAQF_CONFIG", &config), ("WAQF_EGRESS", &egress)])?.status.success()
    );
    assert!(!off.calls().iter().any(|c| c.contains("antivirus") || c.contains("clamd")), "{:?}", off.calls());

    let (with, config, egress) = prepared("av-on", on, "waqf-mail\nwaqf-av\n")?;
    let env = [("FAKE_HEALTHY", new.as_str()), ("WAQF_CONFIG", &config), ("WAQF_EGRESS", &egress)];
    assert!(with.run(&new, &env)?.status.success());
    let calls = with.calls();
    let composed: Vec<_> = calls.iter().filter(|c| c.starts_with("docker ") && c.contains(" compose ")).collect();
    assert!(!composed.is_empty() && composed.iter().all(|c| c.contains("/compose.antivirus.yaml ")), "{composed:?}");
    assert_eq!(started(&with), 1);
    let sealed = |c: &&String| c.starts_with("docker-env") && c.split(" av=").nth(1).is_some_and(|sha| sha.len() == 64);
    assert!(calls.iter().any(|c| sealed(&c)), "empreinte des réglages : {calls:?}");
    assert!(composed.last().is_some_and(|c| c.ends_with(" up --detach clamd freshclam")), "en dernier : {composed:?}");

    // Antivirus qui ne démarre pas : la livraison reste faite, et le dit.
    let docker = with.0.join("bin/docker");
    let failing =
        fs::read_to_string(&docker)?.replace("case \"$*\" in", "case \"$*\" in *' clamd freshclam') exit 1;;");
    fs::write(&docker, failing)?;
    let out = with.run(&new, &env)?;
    assert!(out.status.success() && String::from_utf8_lossy(&out.stderr).contains("antivirus non démarré"));
    assert_eq!(with.current(), Some(new.clone()));

    // Retour arrière : l'antivirus n'est pas démarré par une livraison refusée.
    let (back, config, egress) = prepared("av-back", on, "waqf-mail\nwaqf-av\n")?;
    fs::write(back.0.join("state/current-digest"), format!("{previous}\n"))?;
    let env = [("FAKE_HEALTHY", previous.as_str()), ("WAQF_CONFIG", &config), ("WAQF_EGRESS", &egress)];
    assert!(!back.run(&new, &env)?.status.success());
    assert_eq!(started(&back), 0);

    for bridges in ["waqf-mail\n", "waqf-av2\n", ""] {
        let (bare, config, egress) = prepared("av-bare", on, bridges)?;
        let out = bare.run(&new, &[("FAKE_HEALTHY", &new), ("WAQF_CONFIG", &config), ("WAQF_EGRESS", &egress)])?;
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("waqf-av"), "{bridges:?}");
        assert!(!bare.calls().iter().any(|c| c.starts_with("docker digest")), "{:?}", bare.calls());
    }
    Ok(())
}

/// P6-T11c2 : `ai_relay` vers notre relais l'ajoute à toutes les commandes. Il démarre après un succès, avec la nouvelle image ; sa panne
/// n'annule rien. Sans filtre de sortie pour son pont, rien n'est livré.
#[test]
fn ac_p6_t11_deploy_adds_the_relay_only_when_asked() -> TestResult {
    let (previous, new) = (digest('e'), digest('d'));
    let on = "ai_relay = \"http://relay:3128\"\n";
    let prepared = |name: &str, text: &str, bridges: &str| -> Result<(Sandbox, String, String), Box<dyn Error>> {
        let sandbox = Sandbox::new(name)?;
        let (config, egress) = (sandbox.0.join("config.toml"), sandbox.0.join("ponts"));
        fs::write(&config, text)?;
        fs::write(&egress, bridges)?;
        Ok((sandbox, config.display().to_string(), egress.display().to_string()))
    };
    let started = |s: &Sandbox| s.calls().iter().filter(|c| c.ends_with(" up --detach relay")).count();
    let not_added = "relais de la pile non ajouté";

    for (name, text, said) in [
        ("relay-off", format!("# {on}"), false),
        ("relay-theirs", on.replace("relay:", "proxy.example.org:"), true),
        ("relay-slash", on.replace("3128", "3128/"), true),
    ] {
        let (off, config, egress) = prepared(name, &text, "waqf-mail\n")?;
        let env = [("FAKE_HEALTHY", new.as_str()), ("WAQF_CONFIG", &config), ("WAQF_EGRESS", &egress)];
        let out = off.run(&new, &env)?;
        assert!(out.status.success(), "{name}");
        assert_eq!(String::from_utf8_lossy(&out.stderr).contains(not_added), said, "{name}");
        assert!(!off.calls().iter().any(|c| c.contains("compose.relay") || c.ends_with(" relay")), "{:?}", off.calls());
    }

    let (with, config, egress) = prepared("relay-on", on, "waqf-mail\nwaqf-av\nwaqf-ai\n")?;
    let env = [("FAKE_HEALTHY", new.as_str()), ("WAQF_CONFIG", &config), ("WAQF_EGRESS", &egress)];
    let done = with.run(&new, &env)?;
    assert!(done.status.success());
    let calls = with.calls();
    let composed: Vec<_> = calls.iter().filter(|c| c.starts_with("docker ") && c.contains(" compose ")).collect();
    assert!(!composed.is_empty() && composed.iter().all(|c| c.contains("/compose.relay.yaml ")), "{composed:?}");
    assert_eq!(started(&with), 1);
    let said = |out: &Output| String::from_utf8_lossy(&out.stderr).contains("relais d'IA non démarré");
    assert!(!said(&done));
    let last = composed.iter().rfind(|c| c.contains(" up ")).ok_or("aucune commande")?;
    assert!(last.contains(&new) && last.ends_with(" up --detach relay"), "en dernier, nouvelle image : {last}");

    // `up` réussit, mais le relais s'arrête aussitôt et redémarre sans fin.
    for state in ["boucle", "restarting 3"] {
        let out = with.run(&new, &[env[0], env[1], env[2], ("FAKE_RELAY", state)])?;
        assert!(out.status.success() && said(&out), "{state}");
    }
    let before = with.calls().len();
    for hosts in ["api.example.org' b", "api.example.org:443", "$(id)"] {
        let out = with.run(&new, &[env[0], env[1], env[2], ("WAQF_AI_HOSTS", hosts)])?;
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("WAQF_AI_HOSTS"), "{hosts}");
    }
    assert_eq!(with.calls().len(), before, "refusé avant tout outil");
    let named = with.run(&new, &[env[0], env[1], env[2], ("WAQF_AI_HOSTS", "api.example.org b-2.example.net")])?;
    assert!(named.status.success() && !said(&named));

    let docker = with.0.join("bin/docker");
    let failing = fs::read_to_string(&docker)?.replace("case \"$*\" in", "case \"$*\" in *' --detach relay') exit 1;;");
    fs::write(&docker, failing)?;
    let out = with.run(&new, &env)?;
    assert!(out.status.success() && said(&out));
    assert_eq!(with.current(), Some(new.clone()));

    let (back, config, egress) = prepared("relay-back", on, "waqf-ai\n")?;
    fs::write(back.0.join("state/current-digest"), format!("{previous}\n"))?;
    let env = [("FAKE_HEALTHY", previous.as_str()), ("WAQF_CONFIG", &config), ("WAQF_EGRESS", &egress)];
    assert!(!back.run(&new, &env)?.status.success());
    assert_eq!(started(&back), 0, "une livraison refusée ne démarre pas le relais");

    for bridges in ["waqf-mail\nwaqf-av\n", "waqf-ai2\n", ""] {
        let (bare, config, egress) = prepared("relay-bare", on, bridges)?;
        let out = bare.run(&new, &[("FAKE_HEALTHY", &new), ("WAQF_CONFIG", &config), ("WAQF_EGRESS", &egress)])?;
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("waqf-ai"), "{bridges:?}");
        assert!(!bare.calls().iter().any(|c| c.starts_with("docker digest")), "{:?}", bare.calls());
    }
    Ok(())
}

/// P1-T25e : `[voice]` vers le service de la pile l'ajoute à toutes les commandes. Il démarre après un succès ; sa panne n'annule rien.
/// Sans le fichier du modèle, rien n'est livré. Un autre serveur de voix n'ajoute rien.
#[test]
fn ac_p1_t25_deploy_adds_the_voice_only_when_asked() -> TestResult {
    let (previous, new) = (digest('e'), digest('d'));
    let on = "[voice]\nurl = \"http://voice:8080/v1\"\nmodel = \"small\"\n";
    let prepared = |name: &str, text: &str, model: Option<&str>| -> Result<(Sandbox, String), Box<dyn Error>> {
        let sandbox = Sandbox::new(name)?;
        let config = sandbox.0.join("config.toml");
        fs::write(&config, text)?;
        fs::create_dir_all(sandbox.0.join("state/voice"))?;
        if let Some(model) = model {
            fs::write(sandbox.0.join("state/voice").join(model), "ggml")?;
        }
        Ok((sandbox, config.display().to_string()))
    };
    let usual = Some("ggml-small-q5_1.bin");
    let has = |out: &Output, text: &str| String::from_utf8_lossy(&out.stderr).contains(text);
    let starts = |call: &String| call.ends_with(" up --detach --wait --wait-timeout 120 voice");

    for (name, text, said) in [
        ("voice-none", "log_level = \"info\"\n".to_owned(), false),
        ("voice-off", on.replace("[voice]", "# [voice]").replace("url", "# url").replace("model", "# model"), false),
        ("voice-theirs", on.replace("voice:8080", "transcription:8000"), true),
    ] {
        let (off, config) = prepared(name, &text, None)?;
        let out = off.run(&new, &[("FAKE_HEALTHY", &new), ("WAQF_CONFIG", &config)])?;
        assert!(out.status.success(), "{name}");
        assert_eq!(has(&out, "service de voix de la pile non ajouté"), said, "{name}");
        assert!(!off.calls().iter().any(|c| c.contains("compose.voice") || starts(c)), "{:?}", off.calls());
    }

    let (with, config) = prepared("voice-on", on, usual)?;
    let env = [("FAKE_HEALTHY", new.as_str()), ("WAQF_CONFIG", &config)];
    let out = with.run(&new, &env)?;
    assert!(out.status.success() && !has(&out, "service de voix"));
    let calls = with.calls();
    let composed: Vec<_> = calls.iter().filter(|c| c.starts_with("docker ") && c.contains(" compose ")).collect();
    assert!(!composed.is_empty() && composed.iter().all(|c| c.contains("/compose.voice.yaml ")), "{composed:?}");
    assert!(composed.last().is_some_and(|c| starts(c)), "en dernier : {composed:?}");
    let out = with.run(&new, &[env[0], env[1], ("FAKE_DOCKER_FAIL", " voice")])?;
    assert!(out.status.success() && has(&out, "service de voix non démarré"));
    assert_eq!(with.current(), Some(new.clone()));

    let (back, config) = prepared("voice-back", on, usual)?;
    fs::write(back.0.join("state/current-digest"), format!("{previous}\n"))?;
    assert!(!back.run(&new, &[("FAKE_HEALTHY", &previous), ("WAQF_CONFIG", &config)])?.status.success());
    assert!(!back.calls().iter().any(starts), "une livraison refusée ne démarre pas la voix");

    let (bare, config) = prepared("voice-bare", on, Some("autre.bin"))?;
    let out = bare.run(&new, &[("FAKE_HEALTHY", &new), ("WAQF_CONFIG", &config)])?;
    assert!(!out.status.success() && has(&out, "voice-model.sh"));
    // Posé à la main, fermé aux autres : le conteneur ne le lirait pas.
    let (file, folder) = (bare.0.join("state/voice/autre.bin"), bare.0.join("state/voice"));
    let named = [("FAKE_HEALTHY", new.as_str()), ("WAQF_CONFIG", &config), ("WAQF_VOICE_FILE", "autre.bin")];
    for (path, closed, open) in [(&file, 0o640, 0o644), (&folder, 0o750, 0o755)] {
        fs::set_permissions(path, fs::Permissions::from_mode(closed))?;
        let out = bare.run(&new, &named)?;
        assert!(!out.status.success() && has(&out, "illisible par le conteneur"), "{}", path.display());
        fs::set_permissions(path, fs::Permissions::from_mode(open))?;
    }
    assert!(bare.calls().is_empty(), "refusé avant tout outil : {:?}", bare.calls());
    // Le modèle choisi par l'organisation.
    assert!(bare.run(&new, &named)?.status.success());
    Ok(())
}

/// Deux livraisons en même temps (P2-T22a) entrelaceraient sauvegarde, migration, démarrage et digest noté : la
/// seconde s'arrête avant tout outil, sans toucher au digest en service.
#[test]
fn ac_p2_t22a_deploy_refuses_concurrent_run() -> TestResult {
    let sandbox = Sandbox::new("concurrent")?;
    let (previous, new) = (digest('7'), digest('8'));
    fs::write(sandbox.0.join("state/current-digest"), format!("{previous}\n"))?;
    let out = sandbox.run_while_locked(&new, &[("FAKE_HEALTHY", &new), ("FAKE_POSTGRES", "1")])?;
    assert!(!out.status.success(), "seconde livraison acceptée pendant la première");
    assert!(String::from_utf8_lossy(&out.stderr).contains("une autre livraison est en cours"), "message attendu");
    assert!(sandbox.calls().is_empty(), "aucun outil appelé : {:?}", sandbox.calls());
    assert_eq!(sandbox.current(), Some(previous), "digest en service inchangé");
    // Le verrou est libéré à la fin d'une livraison : la suivante passe.
    assert!(sandbox.run(&new, &[("FAKE_HEALTHY", &new), ("FAKE_POSTGRES", "1")])?.status.success());
    assert_eq!(sandbox.current(), Some(new));
    Ok(())
}

/// La sauvegarde avant migration (G10) porte sur la base EN SERVICE (P2-T22a) : si `compose.yaml` a changé l'image de
/// PostgreSQL, la démarrer pour la sauvegarde ne doit pas d'abord la recréer sur la nouvelle image.
#[test]
fn ac_p2_t22a_deploy_backs_up_running_base_without_recreating() -> TestResult {
    let sandbox = Sandbox::new("no-recreate")?;
    let new = digest('9');
    assert!(sandbox.run(&new, &[("FAKE_HEALTHY", &new), ("FAKE_POSTGRES", "1")])?.status.success());
    let calls = sandbox.calls();
    let backup = calls.iter().position(|c| c.starts_with("backup ")).ok_or("sauvegarde absente")?;
    let before: Vec<&String> = calls.iter().take(backup).filter(|c| c.contains(" up ")).collect();
    assert!(!before.is_empty(), "base démarrée avant la sauvegarde : {calls:?}");
    assert!(before.iter().all(|c| c.contains(" up --detach --wait --no-recreate postgres")), "{before:?}");
    Ok(())
}

/// Une livraison applique un `config.toml` ou un `Caddyfile` changé, même avec le même digest (P2-T22e, audit L5) :
/// Compose ne compare que la configuration des services, pas le contenu d'un fichier monté. L'empreinte de chaque
/// fichier est donc une étiquette du service qui le lit : un fichier changé recrée le service.
#[test]
fn ac_p2_t22e_config_change_recreates_services() -> TestResult {
    let compose = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack/compose.yaml"))?;
    assert!(
        compose.contains("      waqf.config-sha256: ${WAQF_CONFIG_SHA:-}\n"),
        "étiquette de l'empreinte de config.toml"
    );
    assert!(
        compose.contains("      waqf.caddyfile-sha256: ${WAQF_CADDYFILE_SHA:-}\n"),
        "étiquette de l'empreinte du Caddyfile"
    );
    let sandbox = Sandbox::new("config-sha")?;
    let new = digest('e');
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &new)])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let sha = |name: &str| -> Result<String, Box<dyn Error>> {
        let out = Command::new("sha256sum").arg(sandbox.0.join("scripts").join(name)).output()?;
        Ok(String::from_utf8(out.stdout)?.split_whitespace().next().unwrap_or_default().to_owned())
    };
    let wanted = format!("docker-env config={} caddyfile={} av=", sha("config.toml")?, sha("Caddyfile")?);
    assert!(sandbox.calls().contains(&wanted), "{wanted} attendu : {:?}", sandbox.calls());
    Ok(())
}

/// P2-T38a : comme `waqf-compose`, une livraison donne à l'application le secret d'envoi si, et seulement si, `waqf.env`
/// le demande, dans chaque commande.
#[test]
fn ac_p2_t38_deploy_adds_the_send_overlay_only_when_asked() -> TestResult {
    let new = digest('d');
    for (name, value, added) in
        [("send-on", "oui", Some(true)), ("send-off", "non", Some(false)), ("send-typo", "1", None)]
    {
        let sandbox = Sandbox::new(name)?;
        let out = sandbox.run(&new, &[("FAKE_HEALTHY", &new), ("WAQF_SEND_SECRET", value)])?;
        assert_eq!(out.status.success(), added.is_some(), "{value} : {}", String::from_utf8_lossy(&out.stderr));
        let calls = sandbox.calls();
        let composed: Vec<_> = calls.iter().filter(|c| c.starts_with("docker ") && c.contains(" compose ")).collect();
        assert_eq!(composed.is_empty(), added.is_none(), "{calls:?}");
        assert!(composed.iter().all(|c| Some(c.contains("/compose.send.yaml ")) == added), "{composed:?}");
    }
    Ok(())
}

/// P2-T50d : une version a déjà été en service, mais sa base n'est pas sous le nom attendu (serveur aux noms d'avant,
/// `WAQF_VOLUMES` oublié) : rien n'est créé, sinon Compose démarrerait sur une base vide.
#[test]
fn ac_p2_t50_deploy_never_starts_on_an_empty_base() -> TestResult {
    let (old, new) = (digest('a'), digest('b'));
    let kept = ("FAKE_VOLUME", "waqf-staging_pgdata");
    let sandbox = Sandbox::new("volumes")?;
    fs::write(sandbox.0.join("state/current-digest"), format!("{old}\n"))?;
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &new), kept])?;
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success() && said.contains("waqf_pgdata"), "{said}");
    assert!(!sandbox.calls().iter().any(|c| c.contains(" compose ")), "{:?}", sandbox.calls());
    assert_eq!(sandbox.current(), Some(old));
    let out = sandbox.run(&new, &[("FAKE_HEALTHY", &new), kept, ("WAQF_VOLUMES", "waqf-staging")])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    // Première livraison : aucune base à retrouver.
    let first = Sandbox::new("volumes-premiere")?;
    assert!(first.run(&new, &[("FAKE_HEALTHY", &new), kept])?.status.success());
    Ok(())
}

/// Ce que lit « waqf rollback » quand la base a changé : la dernière sauvegarde que la version remplacée sait lire, même après des
/// livraisons ratées, quel que soit le script qui a appelé celui-ci.
#[test]
fn ac_p2_t54_deploy_notes_the_last_backup_the_old_version_reads() -> TestResult {
    let (old, new) = (digest('1'), digest('2'));
    let dump = |n: u8| format!("avant-migration-2027010{n}T000000Z.dump");
    let sandbox = Sandbox::new("lisible")?;
    let (state, backups) = (sandbox.0.join("state"), sandbox.0.join("backups"));
    fs::create_dir(&backups)?;
    fs::write(sandbox.0.join("schema"), "190\n")?;
    fs::write(state.join("current-digest"), format!("{old}\n"))?;
    let folder = backups.display().to_string();
    let run = |to: &str, healthy: &str, n: u8, more: &[(&str, &str)]| -> Result<bool, Box<dyn Error>> {
        let name = dump(n);
        let mut env =
            vec![("FAKE_HEALTHY", healthy), ("FAKE_POSTGRES", "1"), ("WAQF_BACKUPS", &folder), ("FAKE_DUMP", &name)];
        env.extend(more);
        Ok(sandbox.run(to, &env)?.status.success())
    };
    let leaving = || fs::read_to_string(state.join("leaving"));
    // Ratée sans toucher à la base, puis après l'avoir changée : la deuxième sauvegarde est la bonne, les suivantes trop tardives.
    assert!(!run(&new, &old, 1, &[])?);
    assert_eq!(leaving()?, format!("{old} 190 {}\n", dump(1)));
    assert!(!run(&new, &old, 2, &[("FAKE_MIGRATE", "1")])?);
    assert!(run(&old, &old, 3, &[])?, "la même version, livrée de nouveau");
    assert_eq!(leaving()?, format!("{old} 190 {}\n", dump(2)));
    assert!(run(&new, &new, 4, &[])?);
    assert!(!state.join("leaving").exists());
    assert_eq!(fs::read_to_string(state.join("replaced"))?, format!("{old} 190 {}\n", dump(2)));
    // Schéma illisible : rien n'est promis, et la livraison continue.
    fs::remove_file(sandbox.0.join("schema"))?;
    assert!(run(&old, &old, 5, &[])?);
    assert_eq!(fs::read_to_string(state.join("replaced"))?, format!("{new} 0 -\n"));
    Ok(())
}
