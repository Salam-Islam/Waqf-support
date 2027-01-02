//! `deploy/stack/offsite.sh` et `offsite-open.sh` (P2-T7b), sans Docker ni réseau : `docker` lit un dossier local, `age`
//! est remplacé par un en-tête suivi du contenu inversé (`rev`), et `curl` range chaque dépôt dans un dossier.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

const DUMP: &str = "waqf-20261230T031700Z.dump";
/// Contenu des fichiers reçus ; leur nom est leur empreinte.
const FILES: [&str; 3] = ["un", "deux", "trois"];

/// Personne effacée à la demande, d'après la base ; la liste la nomme.
const ERASED: &str = "0190a8f0-0000-7000-8000-0000000000c1";
const LINE: &str = "contact 0190a8f0-0000-7000-8000-0000000000c1 contact-efface\n";

const DOCKER: &str = r#"#!/bin/bash
echo "docker $*" >>"$HERE/calls.log"
case "$*" in
'ps '*service=postgres*) echo cid123 ;;
'ps '*service=app*) echo app123 ;;
'inspect --format {{.Image}}'*) echo sha256:image ;;
inspect*) echo type=bind,source=/srv/waqf/blobs ;;
*psql*) case $(cat) in
	*org_backup_days*) echo "${FAKE_DAYS:-}" ;;
	*contact_erasures*) [[ -z ${FAKE_ERASED_FAIL:-} ]] || exit 1; if [[ -n $FAKE_ERASED ]]; then echo "$FAKE_ERASED"; fi ;;
	*) cat "$HERE/kept" ;;
	esac ;;
'run '*) script=${!#}
	[[ -z ${FAKE_RUN_FAIL:-} || $script != *"$FAKE_RUN_FAIL"* ]] || { echo debut; exit 125; }
	exec bash -c "${script//\/blobs/$HERE/blobs}" ;;
*) exit 9 ;;
esac
"#;
const AGE: &str = r#"#!/bin/bash
echo "age $*" >>"$HERE/calls.log"
if [[ $1 == --encrypt ]]; then
	[[ -z ${FAKE_AGE_CLEAR:-} ]] || { cat >"$5"; exit 0; }
	{ echo age-encryption.org/v1; base64 -w0 | rev; } >"$5"
else
	tail -n +2 "$4" | rev | base64 -d
fi
"#;
const CURL: &str = r#"#!/bin/bash
echo "curl $*" >>"$HERE/calls.log"
cat >>"$HERE/stdin.log"
case ${!#} in
*/api/token) [[ -n ${FAKE_ROLE:-} ]] || exit 22; echo jeton-machine==; exit 0 ;;
*/security-credentials/) echo "$FAKE_ROLE"; exit 0 ;;
*/security-credentials/*) printf '{\n  "Code" : "Success",\n  "AccessKeyId" : "ASIAROLE",\n  "SecretAccessKey" : "secret+du/role",\n  "Token" : "jeton/du+role==",\n  "Expiration" : "2026-12-30T23:00:00Z"\n}'; exit 0 ;;
esac
[[ -z ${FAKE_PUT_FAIL:-} || $* != *"$FAKE_PUT_FAIL"* ]] || exit 22
url=${!#}
while (($# > 1)); do
	case $1 in
	--request) echo -n "${FAKE_CODE:-403}"; exit 0 ;;
	--upload-file) from=$2 ;;
	--dump-header) headers=$2 ;;
	--header) [[ $2 != "Content-MD5: "* ]] || md5=${2#*: }; [[ $2 != "x-amz-content-sha256: "* ]] || sum=${2#*: } ;;
	esac
	shift
done
url=${url#https://s3.example.org/copie/}
to="$HERE/far/${url#https://copie.s3.eu-west-3.amazonaws.com/}"
# Comme un stockage à verrou : un dépôt sans empreinte, ou reçu abîmé, est refusé.
[[ ${md5:-} == "$(openssl dgst -md5 -binary "$from" | base64)" && "${sum:-}  -" == "$(sha256sum <"$from")" ]] || exit 22
mkdir -p "$(dirname "$to")"
cp "$from" "$to"
[[ -n ${FAKE_NO_VERSION:-} ]] || printf 'x-amz-version-id: v1\r\n' >"$headers"
touch "$headers"
"#;

fn stack() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack")
}

fn sha(text: &str) -> Result<String, Box<dyn Error>> {
    let out = Command::new("sh").args(["-c", "printf %s \"$1\" | sha256sum", "sh", text]).output()?;
    Ok(String::from_utf8(out.stdout)?.split(' ').next().ok_or("empreinte")?.to_owned())
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// Un dépôt au loin : son nom et son contenu.
type Sent = (String, Vec<u8>);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-offsite-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir_all(dir.join("backups"))?;
        for (tool, body) in [("docker", DOCKER), ("age", AGE), ("curl", CURL)] {
            fs::write(dir.join("bin").join(tool), body)?;
            fs::set_permissions(dir.join("bin").join(tool), fs::Permissions::from_mode(0o755))?;
        }
        fs::write(dir.join("backups").join(DUMP), "PGDMP-secret")?;
        fs::write(dir.join("backups").join(DUMP.replace(".dump", ".roles.sql")), "CREATE ROLE app_rw;")?;
        let sandbox = Self(dir);
        let mut kept = String::new();
        for content in FILES {
            kept.push_str(&sandbox.blob(content)?);
            kept.push('\n');
        }
        fs::write(sandbox.0.join("kept"), kept)?;
        fs::write(sandbox.0.join("blobs/erasures.list"), LINE)?;
        sandbox.config(&format!("RECIPIENT=age1{}\n", "q".repeat(58)))?;
        Ok(sandbox)
    }

    /// Fichier reçu, rangé comme par l'application.
    fn blob(&self, content: &str) -> Result<String, Box<dyn Error>> {
        let path = Self::place(&self.0.join("blobs"), content)?;
        fs::create_dir_all(path.parent().ok_or("dossier")?)?;
        fs::write(path, content)?;
        sha(content)
    }

    fn config(&self, recipient: &str) -> TestResult {
        let path = self.0.join("offsite.env");
        fs::write(
            &path,
            format!(
                "# copie\nURL=https://s3.example.org/copie\nREGION=nl-ams\n{recipient}ACCESS_KEY=CLE\nSECRET_KEY=tres-secret\n"
            ),
        )?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(())
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        self.script("offsite.sh", args, env)
    }

    fn script(&self, name: &str, args: &[&str], env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        Ok(Command::new("bash")
            .arg(stack().join(name))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("HERE", &self.0)
            .env("FAKE_ERASED", ERASED)
            .env("WAQF_BACKUPS", self.0.join("backups"))
            .env("WAQF_OFFSITE", self.0.join("offsite.env"))
            .envs(env.iter().copied())
            .output()?)
    }

    /// `offsite-open.sh` sur tout ce qui a été déposé, vers un dossier neuf.
    fn open(&self, to: &str) -> Result<(Output, PathBuf), Box<dyn Error>> {
        let (key, far, open) = (self.0.join("cle"), self.0.join("far"), self.0.join(to));
        fs::write(&key, "clé privée")?;
        let args = [key, far, open.clone()].map(|path| path.display().to_string());
        Ok((self.script("offsite-open.sh", &args.each_ref().map(String::as_str), &[])?, open))
    }

    /// Chemin d'un fichier rangé par son empreinte, sous `root`.
    fn place(root: &Path, content: &str) -> Result<PathBuf, Box<dyn Error>> {
        let name = sha(content)?;
        Ok(root.join("sha256").join(name.get(..2).ok_or("nom")?).join(name.get(2..4).ok_or("nom")?).join(name))
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.join("calls.log")).unwrap_or_default()
    }

    /// Tout ce qui a été déposé au loin : noms relatifs et contenus.
    fn far(&self) -> Result<Vec<Sent>, Box<dyn Error>> {
        let root = self.0.join("far");
        let mut found = Vec::new();
        let mut todo = vec![root.clone()];
        while let Some(dir) = todo.pop() {
            for entry in fs::read_dir(&dir).into_iter().flatten() {
                let path = entry?.path();
                if path.is_dir() {
                    todo.push(path);
                } else {
                    found.push((path.strip_prefix(&root)?.display().to_string(), fs::read(&path)?));
                }
            }
        }
        found.sort();
        Ok(found)
    }

    fn bundles(&self) -> Result<usize, Box<dyn Error>> {
        Ok(self.far()?.iter().filter(|(name, _)| name.starts_with("files/")).count())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Tout part chiffré, rien en clair, la clé de l'hébergeur n'est jamais dans les arguments, et la copie se rouvre à
/// l'identique.
#[test]
fn ac_p2_t7_offsite_is_sealed_and_opens_again() -> TestResult {
    let sandbox = Sandbox::new("ok")?;
    let out = sandbox.run(&[], &[])?;
    assert!(out.status.success(), "{}", text(&out));
    let far = sandbox.far()?;
    assert_eq!(far.len(), 4, "base, rôles, un paquet, inventaire : {far:?}");
    for (name, content) in &far {
        assert!(content.starts_with(b"age-encryption.org/v1\n"), "{name} chiffré");
        for clear in ["PGDMP-secret", "contact-efface", "trois"] {
            assert!(!content.windows(clear.len()).any(|w| w == clear.as_bytes()), "{name} : {clear} en clair");
        }
    }
    let calls = sandbox.calls();
    assert!(!calls.contains("tres-secret") && !text(&out).contains("tres-secret"), "secret visible");
    assert!(fs::read_to_string(sandbox.0.join("stdin.log"))?.contains("user = \"CLE:tres-secret\""));
    for protection in ["--network none", "--read-only", "--cap-drop ALL", ",target=/blobs,readonly"] {
        assert!(calls.contains(protection), "{protection} attendu");
    }
    let (out, open) = sandbox.open("ouvert")?;
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(fs::read_to_string(open.join("backups").join(DUMP))?, "PGDMP-secret");
    assert_eq!(fs::read_to_string(open.join("blobs/erasures.list"))?, LINE);
    for content in FILES {
        assert_eq!(fs::read_to_string(Sandbox::place(&open.join("blobs"), content)?)?, content);
    }
    Ok(())
}

/// Un fichier abîmé, un paquet manquant ou un inventaire absent : l'ouverture le dit et échoue.
#[test]
fn ac_p2_t7_offsite_open_refuses_damaged_or_partial_copies() -> TestResult {
    let sandbox = Sandbox::new("damaged")?;
    fs::write(Sandbox::place(&sandbox.0.join("blobs"), "deux")?, "autre")?;
    assert!(sandbox.run(&[], &[])?.status.success());
    let (out, open) = sandbox.open("abime")?;
    assert!(!out.status.success() && text(&out).contains("2 fichier(s) sur 3"), "{}", text(&out));
    assert!(!Sandbox::place(&open.join("blobs"), "deux")?.exists(), "fichier abîmé gardé");
    assert!(Sandbox::place(&open.join("blobs"), "trois")?.exists(), "les autres sont ouverts");
    fs::remove_dir_all(sandbox.0.join("far/files"))?;
    let (out, _) = sandbox.open("sans-paquet")?;
    assert!(!out.status.success() && text(&out).contains("0 fichier(s) sur 3"), "{}", text(&out));
    fs::remove_dir_all(sandbox.0.join("far/inventory"))?;
    assert!(!sandbox.open("sans-inventaire")?.0.status.success());
    Ok(())
}

/// Un fichier purgé depuis reste dans d'anciens paquets : il ne revient pas à l'ouverture. S'il part pendant la copie,
/// ce n'est pas une perte.
#[test]
fn ac_p2_t7_offsite_purged_files_do_not_come_back() -> TestResult {
    let sandbox = Sandbox::new("purged")?;
    assert!(sandbox.run(&[], &[])?.status.success());
    fs::write(sandbox.0.join("kept"), format!("{}\n{}\n", sha("un")?, sha("deux")?))?;
    fs::rename(
        sandbox
            .far()?
            .iter()
            .find(|(n, _)| n.starts_with("inventory/"))
            .map(|(n, _)| sandbox.0.join("far").join(n))
            .ok_or("inventaire")?,
        sandbox.0.join("far/inventory/20200101T000000Z.txt.age"),
    )?;
    assert!(sandbox.run(&[], &[])?.status.success());
    let (out, open) = sandbox.open("ouvert")?;
    assert!(out.status.success(), "{}", text(&out));
    assert!(!Sandbox::place(&open.join("blobs"), "trois")?.exists(), "fichier purgé revenu");
    Ok(())
}

/// Un fichier que la base garde encore mais que le disque n'a plus : les autres partent, puis la copie est en échec.
#[test]
fn ac_p2_t7_offsite_lost_file_is_an_alert() -> TestResult {
    let sandbox = Sandbox::new("lost")?;
    fs::remove_file(Sandbox::place(&sandbox.0.join("blobs"), "deux")?)?;
    let out = sandbox.run(&[], &[])?;
    assert!(!out.status.success() && text(&out).contains("1 fichier(s)"), "{}", text(&out));
    assert_eq!(sandbox.far()?.len(), 4, "le reste est parti, inventaire compris");
    assert!(!sandbox.run(&["--check"], &[])?.status.success());
    Ok(())
}

/// Autre espace ou autre clé : tout repart, au lieu de croire la nouvelle copie complète.
#[test]
fn ac_p2_t7_offsite_new_target_gets_everything() -> TestResult {
    let sandbox = Sandbox::new("target")?;
    assert!(sandbox.run(&[], &[])?.status.success());
    fs::remove_dir_all(sandbox.0.join("far"))?;
    sandbox.config(&format!("RECIPIENT=age1{}\n", "p".repeat(58)))?;
    let out = sandbox.run(&[], &[])?;
    assert!(text(&out).contains("3 fichier(s) en 1 paquet(s)"), "{}", text(&out));
    assert_eq!(sandbox.far()?.len(), 4, "la base aussi");
    Ok(())
}

/// Le lendemain, seuls les nouveaux fichiers partent ; dix jours plus tard, tous repartent.
#[test]
fn ac_p2_t7_offsite_sends_new_files_then_everything_again() -> TestResult {
    let sandbox = Sandbox::new("slots")?;
    assert!(sandbox.run(&[], &[("WAQF_BUNDLE_BYTES", "6")])?.status.success());
    assert_eq!(sandbox.bundles()?, 2, "« un » et « deux » ou « trois » : des paquets bornés");
    let out = sandbox.run(&[], &[])?;
    assert!(text(&out).contains("0 fichier(s) en 0 paquet(s)"), "{}", text(&out));
    assert_eq!(sandbox.calls().matches(&format!("db/{DUMP}.age")).count(), 1, "la même base ne repart pas");
    let added = sandbox.blob("quatre")?;
    fs::write(sandbox.0.join("kept"), format!("{}{added}\n", fs::read_to_string(sandbox.0.join("kept"))?))?;
    assert!(text(&sandbox.run(&[], &[])?).contains("1 fichier(s) en 1 paquet(s)"));
    let state = sandbox.0.join("backups/offsite");
    for entry in fs::read_dir(&state)? {
        let path = entry?.path();
        if path.display().to_string().contains("/sent-") {
            fs::rename(&path, state.join("sent-1"))?;
        }
    }
    assert!(text(&sandbox.run(&[], &[])?).contains("4 fichier(s) en 1 paquet(s)"));
    assert!(!state.join("sent-1").exists(), "ancien relevé retiré");
    Ok(())
}

/// Un envoi en échec n'est jamais noté comme fait : la nuit suivante le reprend.
#[test]
fn ac_p2_t7_offsite_failed_upload_is_retried() -> TestResult {
    for part in ["/db/", "/files/", "/inventory/"] {
        let sandbox = Sandbox::new(&format!("fail{}", part.replace('/', "-")))?;
        let out = sandbox.run(&[], &[("FAKE_PUT_FAIL", part)])?;
        assert!(!out.status.success(), "{part} : échec attendu");
        assert!(!sandbox.run(&["--check"], &[])?.status.success(), "{part} : le contrôle le voit");
        assert!(sandbox.run(&[], &[])?.status.success());
        assert_eq!(sandbox.bundles()?, 1, "{part} : fichiers envoyés à la reprise");
        assert!(sandbox.run(&["--check"], &[])?.status.success(), "{part} : contrôle bon après la reprise");
    }
    Ok(())
}

/// La lecture des fichiers se coupe en route (conteneur tué, disque en panne) : le paquet tronqué ne part pas et n'est pas
/// noté comme envoyé ; sans la liste des personnes effacées, l'inventaire ne part pas non plus. La nuit suivante reprend.
#[test]
fn ac_p2_t7_offsite_interrupted_reading_sends_nothing_partial() -> TestResult {
    for (reading, absent) in [("tar --create", "files/"), ("erasures.list", "inventory/")] {
        let sandbox = Sandbox::new(&format!("cut-{}", absent.trim_end_matches('/')))?;
        let out = sandbox.run(&[], &[("FAKE_RUN_FAIL", reading)])?;
        assert!(!out.status.success(), "{reading} : échec attendu : {}", text(&out));
        assert!(
            !sandbox.far()?.iter().any(|(name, _)| name.starts_with(absent)),
            "{reading} : {absent} parti quand même"
        );
        assert!(!sandbox.run(&["--check"], &[])?.status.success(), "{reading} : le contrôle le voit");
        assert!(sandbox.run(&[], &[])?.status.success());
        let (out, open) = sandbox.open("ouvert")?;
        assert!(out.status.success(), "{reading} : {}", text(&out));
        assert_eq!(fs::read_to_string(open.join("blobs/erasures.list"))?, LINE);
    }
    Ok(())
}

/// La liste des personnes effacées a disparu, est vide, ou n'en nomme qu'une partie : la base le sait, l'inventaire ne part
/// pas et la nuit compte comme ratée, sinon ces personnes reviendraient après une restauration.
#[test]
fn ac_p2_t8b_offsite_refuses_a_lost_erasure_list() -> TestResult {
    let sandbox = Sandbox::new("effaces")?;
    let list = sandbox.0.join("blobs/erasures.list");
    let refused = |what: &str, env: &[(&str, &str)], reason: &str| -> TestResult {
        let out = sandbox.run(&[], env)?;
        assert!(!out.status.success() && text(&out).contains(reason), "{what} : {}", text(&out));
        assert!(!sandbox.far()?.iter().any(|(name, _)| name.starts_with("inventory/")), "{what} : inventaire parti");
        assert!(!sandbox.run(&["--check"], &[])?.status.success(), "{what} : le contrôle le voit");
        Ok(())
    };
    let missing = "1 personne(s) effacée(s) absente(s)";
    fs::write(&list, "")?;
    refused("vide", &[], missing)?;
    fs::write(&list, LINE.replace("c1", "c2"))?;
    refused("incomplète", &[], missing)?;
    fs::remove_file(&list)?;
    refused("disparue", &[], missing)?;
    refused("base muette", &[("FAKE_ERASED_FAIL", "1")], "personnes effacées illisibles")?;
    // Personne d'effacé : pas encore de liste, la copie est bonne.
    assert!(sandbox.run(&[], &[("FAKE_ERASED", "")])?.status.success());
    Ok(())
}

/// Rien ne part si le chiffrement n'a pas eu lieu, si le stockage ne garde pas les versions (donc aucun verrou), si les
/// réglages sont lisibles par d'autres ou invalides.
#[test]
fn ac_p2_t7_offsite_refuses_unsafe_copies() -> TestResult {
    let sandbox = Sandbox::new("unsafe")?;
    let out = sandbox.run(&[], &[("FAKE_AGE_CLEAR", "1")])?;
    assert!(!out.status.success() && sandbox.far()?.is_empty(), "{}", text(&out));
    let warned = text(&sandbox.run(&[], &[("FAKE_DAYS", "20")])?);
    assert!(warned.contains("annonce 20 jours"), "{warned}");
    assert!(!text(&sandbox.run(&[], &[("FAKE_DAYS", "35")])?).contains("annonce"));
    fs::remove_dir_all(sandbox.0.join("backups/offsite"))?;
    let out = sandbox.run(&[], &[("FAKE_NO_VERSION", "1")])?;
    assert!(!out.status.success() && text(&out).contains("versions"), "{}", text(&out));
    fs::set_permissions(sandbox.0.join("offsite.env"), fs::Permissions::from_mode(0o640))?;
    assert!(text(&sandbox.run(&[], &[])?).contains("0600"));
    for recipient in ["", "RECIPIENT=AGE-SECRET-KEY-1ABC\n", "RECIPIENT=age1$(id)\n", "AUTRE=1\n"] {
        sandbox.config(recipient)?;
        assert!(!sandbox.run(&[], &[])?.status.success(), "{recipient} refusé");
    }
    Ok(())
}

/// `--probe` : la clé du serveur ne doit ni lire ni effacer.
#[test]
fn ac_p2_t7_offsite_probe_rejects_a_key_that_can_delete() -> TestResult {
    let sandbox = Sandbox::new("probe")?;
    let out = sandbox.run(&["--probe"], &[])?;
    assert!(out.status.success(), "{}", text(&out));
    for code in ["200", "204", "404", "000"] {
        let out = sandbox.run(&["--probe"], &[("FAKE_CODE", code)])?;
        assert!(!out.status.success() && text(&out).contains("trop de droits"), "{code} : {}", text(&out));
    }
    Ok(())
}

/// Sans réglage, la minuterie et le contrôle passent sans rien faire ; seul l'essai refuse.
#[test]
fn ac_p2_t7_offsite_not_configured_does_nothing() -> TestResult {
    let sandbox = Sandbox::new("none")?;
    fs::remove_file(sandbox.0.join("offsite.env"))?;
    for args in [&[][..], &["--check"][..]] {
        let out = sandbox.run(args, &[])?;
        assert!(out.status.success() && text(&out).contains("pas réglée"), "{}", text(&out));
    }
    assert!(!sandbox.run(&["--probe"], &[])?.status.success());
    assert!(sandbox.calls().is_empty(), "ni Docker ni réseau");
    // Réglages perdus après des copies : l'alerte ne s'éteint pas.
    fs::create_dir_all(sandbox.0.join("backups/offsite"))?;
    assert!(sandbox.run(&["--check"], &[])?.status.success(), "un essai raté n'est pas une copie perdue");
    fs::write(sandbox.0.join("backups/offsite/target"), "espace")?;
    assert!(!sandbox.run(&["--check"], &[])?.status.success());
    Ok(())
}

/// Chez AWS, le rôle de la machine remplace la clé : accès relu avant chaque dépôt, jeton signé, rien dans les arguments.
#[test]
fn ac_p2_t54_offsite_uses_the_aws_machine_role() -> TestResult {
    let sandbox = Sandbox::new("role")?;
    let config = |url: &str, more: &str| -> TestResult {
        let recipient = "q".repeat(58);
        fs::write(
            sandbox.0.join("offsite.env"),
            format!("URL={url}\nREGION=eu-west-3\nRECIPIENT=age1{recipient}\nAUTH=instance\n{more}"),
        )?;
        Ok(())
    };
    let aws = "https://copie.s3.eu-west-3.amazonaws.com";
    config(aws, "")?;
    let out = sandbox.run(&[], &[("FAKE_ROLE", "waqf-machine")])?;
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(sandbox.far()?.len(), 4);
    let given = fs::read_to_string(sandbox.0.join("stdin.log"))?;
    assert_eq!(given.matches("user = \"ASIAROLE:secret+du/role\"").count(), 4);
    assert_eq!(given.matches("header = \"x-amz-security-token: jeton/du+role==\"").count(), 4);
    let calls = sandbox.calls();
    assert_eq!(calls.matches("/security-credentials/waqf-machine").count(), 4, "relu avant chaque dépôt");
    for secret in ["jeton", "secret+du/role"] {
        assert!(!calls.contains(secret) && !text(&out).contains(secret), "{secret} visible");
    }
    let out = sandbox.run(&["--probe"], &[])?;
    assert!(!out.status.success() && text(&out).contains("ne donne pas d'accès AWS"), "{}", text(&out));
    // Les accès d'AWS ne partent jamais ailleurs, et une clé oubliée à côté du rôle se dit.
    for (url, more) in [
        ("https://s3.example.org/copie", ""),
        ("https://s3.eu-west-3.amazonaws.com.example.org/copie", ""),
        (aws, "SECRET_KEY=reste\n"),
    ] {
        config(url, more)?;
        fs::remove_file(sandbox.0.join("calls.log"))?;
        let out = sandbox.run(&["--probe"], &[("FAKE_ROLE", "waqf-machine")])?;
        assert!(!out.status.success() && !sandbox.calls().contains("curl"), "{url} {more} : {}", text(&out));
        fs::write(sandbox.0.join("calls.log"), "")?;
    }
    Ok(())
}

/// Unités durcies, installées et lancées après la sauvegarde ; même règle des fichiers gardés que l'export complet.
#[test]
fn ac_p2_t7_offsite_installed_and_uses_the_export_rule() -> TestResult {
    let unit = fs::read_to_string(stack().join("waqf-offsite.service"))?;
    for line in [
        "User=deploy",
        "ExecStart=/srv/waqf/stack/offsite.sh",
        "TimeoutStartSec=6h",
        "NoNewPrivileges=true",
        "ProtectSystem=strict",
        "ReadWritePaths=/srv/waqf/backups",
        "PrivateTmp=true",
    ] {
        assert!(unit.lines().any(|l| l.trim() == line), "service : {line} attendu");
    }
    assert!(fs::read_to_string(stack().join("waqf-offsite.timer"))?.contains("OnCalendar=*-*-* 04:47:00 UTC"));
    let check = fs::read_to_string(stack().join("waqf-backup-check.service"))?;
    assert!(check.contains("ExecStart=/srv/waqf/stack/offsite.sh --check"), "contrôle quotidien");
    let setup = fs::read_to_string(stack().join("setup-server.sh"))?;
    assert!(setup.contains("waqf-offsite.service waqf-offsite.timer\n") && setup.contains("openssl age >/dev/null"));
    assert!(
        setup.contains("waqf-restore-check.timer waqf-offsite.timer waqf-watch.timer >/dev/null"),
        "minuterie activée"
    );
    let kept = |name: &str| -> Result<String, Box<dyn Error>> {
        let script = fs::read_to_string(stack().join(name))?;
        Ok(script.split("readonly KEPT=\"").nth(1).and_then(|s| s.split('"').next()).ok_or("KEPT")?.to_owned())
    };
    // `restore-check.sh` est lui-même comparé à l'export complet (restore_check.rs).
    assert_eq!(kept("offsite.sh")?, kept("restore-check.sh")?);
    for name in ["offsite.sh", "offsite-open.sh"] {
        assert_eq!(fs::metadata(stack().join(name))?.permissions().mode() & 0o111, 0o111, "{name} exécutable");
    }
    Ok(())
}
