//! Modèle CloudFormation `deploy/aws/waqf.yaml` (P2-T54d) : lu comme un texte, sans compte AWS. Sa forme se contrôle avec `cfn-lint`.

use std::error::Error;
use std::fs;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

fn read(name: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy").join(name))?)
}

/// Bloc d'une ressource : de son nom à la suivante.
fn resource<'a>(template: &'a str, name: &str) -> Result<&'a str, Box<dyn Error>> {
    let start = template.find(&format!("\n  {name}:\n")).ok_or("ressource absente")?;
    let rest = template.get(start + 1..).ok_or("bloc")?;
    let end = rest
        .match_indices("\n  ")
        .map(|(i, _)| i)
        .find(|&i| rest.get(i + 3..i + 4).is_some_and(|c| c != " " && c != "#"))
        .unwrap_or(rest.len());
    rest.get(..end).ok_or_else(|| "bloc".into())
}

/// Verrou et effacement : les mêmes durées que `offsite-bucket.sh` ; le rôle dépose, rien d'autre.
#[test]
fn ac_p2_t54_aws_template_matches_the_copy_rules() -> TestResult {
    let template = read("aws/waqf.yaml")?;
    assert!(read("offsite-bucket.sh")?.contains("readonly LOCK_DAYS=30 EXPIRE_DAYS=31"));
    let copies = resource(&template, "Copies")?;
    for rule in [
        "Mode: COMPLIANCE, Days: 30",
        "ExpirationInDays: 31",
        "NoncurrentDays: 1",
        "ExpiredObjectDeleteMarker: true",
        "ObjectLockEnabled: true",
        "VersioningConfiguration: { Status: Enabled }",
        "RestrictPublicBuckets: true",
    ] {
        assert!(copies.contains(rule), "{rule} attendu");
    }
    let role = resource(&template, "Role")?;
    assert_eq!(role.matches("Action:").count(), 2, "{role}");
    assert!(role.contains("Action: \"s3:PutObject\", Resource: !Sub \"${Copies.Arn}/*\"") && !role.contains("Managed"));
    Ok(())
}

/// La machine et ses données survivent à la pile, l'application n'atteint pas les accès du rôle, SSH demande une adresse.
#[test]
fn ac_p2_t54_aws_template_keeps_data_and_closes_doors() -> TestResult {
    let template = read("aws/waqf.yaml")?;
    let machine = resource(&template, "Machine")?;
    for rule in [
        "!If [WithDns, !Ref Dns, !Ref Domain]",
        "DisableApiTermination: true",
        "HttpTokens: required, HttpPutResponseHopLimit: 1",
        "Encrypted: true, DeleteOnTermination: false",
    ] {
        assert!(machine.contains(rule), "{rule} attendu");
    }
    // Pile supprimée : ni la machine, ni ce qui la relie à Internet, ni son rôle ne partent.
    let resources = template.matches("\n    Type: AWS::").count() - template.matches("Type: AWS::EC2::KeyPair").count();
    let resources = resources - template.matches("Type: AWS::EC2::Image::Id").count();
    assert_eq!(template.matches("\n    DeletionPolicy: RetainExceptOnCreate\n").count(), resources);
    assert_eq!(template.matches("\n    UpdateReplacePolicy: Retain\n").count(), resources);
    // Une image « dernière version » changerait seule, et la machine avec elle.
    assert!(template.contains("Type: AWS::EC2::Image::Id") && !template.contains("AWS::SSM"));
    let firewall = resource(&template, "Firewall")?;
    let open: Vec<&str> = firewall.lines().filter(|line| line.contains("0.0.0.0/0")).collect();
    assert_eq!(open.len(), 2, "{firewall}");
    assert!(open.iter().all(|line| line.contains("FromPort: 80,") || line.contains("FromPort: 443,")));
    assert_eq!(firewall.matches("FromPort: 22").count(), 1);
    assert!(firewall.contains("CidrIp: !Ref AdminCidr"));
    Ok(())
}
