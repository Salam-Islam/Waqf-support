//! `waqf offsite` (`deploy/stack/offsite-setup.sh`) et `deploy/offsite-bucket.sh` (P2-T54c), sans réseau : `offsite.sh` et `curl`
//! sont remplacés par des doubles qui notent ce qu'on leur donne.

use std::error::Error;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

type TestResult = Result<(), Box<dyn Error>>;

const RUNUSER: &str = "#!/bin/bash\n[[ $1 == -u && $2 == deploy && $3 == -- ]] || exit 9\nshift 3\nexec \"$@\"\n";
const NOTHING: &str = "#!/bin/bash\nexit 0\n";
const OFFSITE: &str = r#"#!/bin/bash
echo "offsite $* $(stat -c %a "$WAQF_OFFSITE")" >>"$HERE/calls.log"
cp "$WAQF_OFFSITE" "$HERE/given"
[[ ${1:-} != --probe || -z ${FAKE_PROBE_FAIL:-} ]] || exit 1
[[ ${1:-} == --probe || -z ${FAKE_COPY_FAIL:-} ]] || exit 1
"#;
/// Un fournisseur S3 : garde le contenu de chaque réglage et le rend à la relecture.
const CURL: &str = r#"#!/bin/bash
echo "curl $*" >>"$HERE/calls.log"
cat >>"$HERE/stdin.log"
url=${!#}
name=${url##*[/?]}
while (($# > 1)); do
	case $1 in
	--request) method=$2 ;;
	--output) answer=$2 ;;
	--data-binary) body=${2#@} ;;
	esac
	shift
done
: >"$answer"
if [[ $method == GET ]]; then
	if [[ $url == *versions= ]]; then echo "${FAKE_INSIDE:-<ListVersionsResult/>}"; else cat "$HERE/bucket/$name"; fi >"$answer" 2>/dev/null
	echo -n 200
elif [[ $name == espace && -n ${FAKE_TAKEN:-} ]]; then
	echo "<Error><Code>$FAKE_TAKEN</Code><Message>pris</Message></Error>" >"$answer"
	echo -n 409
elif [[ $name == "${FAKE_REFUSED:-}" ]]; then
	echo '<Error><Message>pas permis</Message></Error>' >"$answer"
	echo -n 403
else
	mkdir -p "$HERE/bucket"
	cat ${body:+"$body"} </dev/null >"$HERE/bucket/$name"
	[[ $name != "${FAKE_FORGETS:-}" ]] || : >"$HERE/bucket/$name"
	echo -n 200
fi
"#;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-offsite-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let stack = dir.join("srv/waqf/stack");
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir_all(&stack)?;
        for (path, body) in [
            (dir.join("bin/runuser"), RUNUSER),
            (dir.join("bin/chown"), NOTHING),
            (dir.join("bin/age"), NOTHING),
            (dir.join("bin/curl"), CURL),
            (stack.join("offsite.sh"), OFFSITE),
        ] {
            fs::write(&path, body)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        Ok(Self(dir))
    }

    fn run(&self, script: &str, args: &[&str], answers: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        let mut child = Command::new("bash")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy").join(script))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("HERE", &self.0)
            .env("WAQF_PREFIX", &self.0)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // Un script qui refuse tôt ferme son entrée avant la fin des réponses.
        let _ = child.stdin.take().ok_or("entrée")?.write_all(answers.as_bytes());
        Ok(child.wait_with_output()?)
    }

    fn setup(&self, answers: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        self.run("stack/offsite-setup.sh", &[], answers, env)
    }

    fn bucket(&self, region: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        self.run(
            "offsite-bucket.sh",
            &["https://s3.example.org", region, "espace"],
            "oui\nADMIN\ncle-secrete\njeton-court\n",
            env,
        )
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap_or_default()
    }

    fn config(&self) -> String {
        self.read("srv/waqf/offsite.env")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn recipient() -> String {
    format!("age1{}", "q".repeat(58))
}

/// Un fournisseur quelconque : une réponse mal formée est redemandée, l'essai passe avant tout, le secret ne se voit jamais.
#[test]
fn ac_p2_t54_offsite_setup_writes_settings_after_a_probe() -> TestResult {
    let sandbox = Sandbox::new("ok")?;
    let answers = format!(
        "s3.example.org\nhttps://s3.example.org/copie/\nfr-par\nAGE-SECRET-KEY-1\n{}\nCLE\ntres/secret+=\n",
        recipient()
    );
    let out = sandbox.setup(&answers, &[])?;
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        sandbox.config(),
        format!(
            "URL=https://s3.example.org/copie\nREGION=fr-par\nRECIPIENT={}\nACCESS_KEY=CLE\nSECRET_KEY=tres/secret+=\n",
            recipient()
        )
    );
    assert_eq!(sandbox.read("calls.log"), "offsite --probe 600\noffsite  600\n", "essai, puis première copie");
    assert!(!text(&out).contains("tres/secret"), "{}", text(&out));
    assert!(!sandbox.0.join("srv/waqf/offsite.env.nouveau").exists());
    Ok(())
}

/// AWS : la région est lue dans l'adresse, et le rôle de la machine est proposé d'abord.
#[test]
fn ac_p2_t54_offsite_setup_prefers_the_aws_role() -> TestResult {
    let sandbox = Sandbox::new("aws")?;
    let url = "https://copie.s3.eu-west-3.amazonaws.com";
    let out = sandbox.setup(&format!("{url}\n{}\n\n", recipient()), &[])?;
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(sandbox.config(), format!("URL={url}\nREGION=eu-west-3\nRECIPIENT={}\nAUTH=instance\n", recipient()));
    let out = sandbox.setup(&format!("{url}\n{}\nn\nCLE\nsecret\n", recipient()), &[])?;
    assert!(out.status.success(), "{}", text(&out));
    assert!(sandbox.config().ends_with("ACCESS_KEY=CLE\nSECRET_KEY=secret\n"), "{}", sandbox.config());
    Ok(())
}

/// Un essai manqué ne touche pas à la copie déjà en service ; une première copie manquée se dit et garde le réglage.
#[test]
fn ac_p2_t54_offsite_setup_keeps_the_old_settings_when_the_probe_fails() -> TestResult {
    let sandbox = Sandbox::new("probe")?;
    fs::write(sandbox.0.join("srv/waqf/offsite.env"), "ancien")?;
    let answers = format!("https://s3.example.org/copie\nfr-par\n{}\nCLE\nsecret\n", recipient());
    let out = sandbox.setup(&answers, &[("FAKE_PROBE_FAIL", "1")])?;
    assert!(!out.status.success() && text(&out).contains("rien n'a été changé"), "{}", text(&out));
    assert_eq!(sandbox.config(), "ancien");
    assert!(!sandbox.0.join("srv/waqf/offsite.env.nouveau").exists(), "secret oublié sur le disque");
    let out = sandbox.setup("pas une adresse\n\nhttp://s3.example.org/copie\n", &[])?;
    assert!(!out.status.success(), "{}", text(&out));
    assert_eq!(sandbox.config(), "ancien");
    let out = sandbox.setup(&answers, &[("FAKE_COPY_FAIL", "1")])?;
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(sandbox.config().starts_with("URL=https://s3.example.org/copie\n") && !text(&out).contains("RÉGLÉ"));
    Ok(())
}

/// L'espace est créé avec le verrou et l'effacement seul, relus ensuite ; la clé d'administration ne se voit nulle part.
#[test]
fn ac_p2_t54_offsite_bucket_is_locked_and_expires() -> TestResult {
    let sandbox = Sandbox::new("bucket")?;
    let out = sandbox.bucket("eu-west-3", &[])?;
    assert!(out.status.success(), "{}", text(&out));
    assert!(sandbox.read("bucket/espace").contains("<LocationConstraint>eu-west-3<"));
    let lock = sandbox.read("bucket/object-lock=");
    assert!(lock.contains("<Mode>COMPLIANCE</Mode><Days>30</Days>"), "{lock}");
    let expiry = sandbox.read("bucket/lifecycle=");
    assert!(expiry.contains("<Days>31</Days>") && expiry.contains("<NoncurrentDays>1</NoncurrentDays>"), "{expiry}");
    let calls = sandbox.read("calls.log");
    assert!(calls.contains("x-amz-bucket-object-lock-enabled: true"));
    for secret in ["cle-secrete", "jeton-court"] {
        assert!(!calls.contains(secret) && !text(&out).contains(secret), "{secret} visible");
        assert!(sandbox.read("stdin.log").contains(secret));
    }
    assert!(sandbox.bucket("us-east-1", &[])?.status.success());
    assert_eq!(sandbox.read("bucket/espace"), "", "la région par défaut d'AWS ne se nomme pas");
    assert!(sandbox.bucket("eu-west-3", &[("FAKE_TAKEN", "BucketAlreadyOwnedByYou")])?.status.success(), "rejouable");
    Ok(())
}

/// Un fournisseur qui refuse ou oublie un réglage : l'espace n'est jamais dit prêt.
#[test]
fn ac_p2_t54_offsite_bucket_refuses_a_provider_without_lock() -> TestResult {
    for (name, value, said) in [
        ("FAKE_TAKEN", "BucketAlreadyExists", "déjà pris"),
        ("FAKE_REFUSED", "espace", "création refusée (403) : pas permis"),
        ("FAKE_REFUSED", "object-lock=", "verrou refusé (403)"),
        ("FAKE_REFUSED", "lifecycle=", "refusé (403)"),
        ("FAKE_FORGETS", "object-lock=", "pas gardé le verrou"),
        ("FAKE_FORGETS", "lifecycle=", "pas gardé l'effacement"),
    ] {
        let sandbox = Sandbox::new("nolock")?;
        let out = sandbox.bucket("fr-par", &[(name, value)])?;
        assert!(!out.status.success() && text(&out).contains(said), "{name}={value} : {}", text(&out));
        assert!(!text(&out).contains("PRÊT"));
    }
    // Un espace à soi qui sert déjà à autre chose : ses données partiraient après 31 jours. Refusé sans y toucher.
    let sandbox = Sandbox::new("plein")?;
    let inside = [("FAKE_INSIDE", "<ListVersionsResult><Version><Key>photos</Key></Version></ListVersionsResult>")];
    let out = sandbox.bucket("us-east-1", &inside)?;
    assert!(!out.status.success() && text(&out).contains("contient déjà autre chose"), "{}", text(&out));
    assert!(!sandbox.0.join("bucket/object-lock=").exists() && !sandbox.0.join("bucket/lifecycle=").exists());
    assert!(sandbox.bucket("us-east-1", &[])?.status.success());
    assert!(sandbox.bucket("us-east-1", &inside)?.status.success(), "réglé par ce script : rejouable même plein");
    let sandbox = Sandbox::new("non")?;
    let out = sandbox.run("offsite-bucket.sh", &["https://s3.example.org", "fr-par", "espace"], "non\n", &[])?;
    assert!(!out.status.success() && sandbox.read("calls.log").is_empty(), "{}", text(&out));
    Ok(())
}
