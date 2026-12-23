//! P1-T3a : `Authentication-Results` du seul serveur de confiance de la boîte (ADR 0015, décisions D3 et D5).
//! En-têtes au format des fournisseurs courants, anonymisés (`example.org`, `example.net`, IP de documentation).

use domain::auth::{AuthResults, AuthVerdict, AuthservId, Verified, parse_trusted, suspicious};
use domain::limits;
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn trusted() -> Result<AuthservId, Box<dyn std::error::Error>> {
    Ok(AuthservId::parse("mx.example.org")?)
}

/// Une ligne par cas : `spf dkim dmarc arc from`, ou `unknown`.
fn summary(results: &AuthResults) -> String {
    let show = |v: Option<AuthVerdict>| v.map_or("-".to_owned(), |v| format!("{v:?}").to_lowercase());
    match results {
        AuthResults::Unknown => "unknown".to_owned(),
        AuthResults::Trusted(v) => format!(
            "spf={} dkim={} dmarc={} arc={} from={}",
            show(v.spf),
            show(v.dkim),
            show(v.dmarc),
            show(v.arc),
            v.dmarc_from.as_deref().unwrap_or("-")
        ),
    }
}

#[test]
fn ac_p1_t3_auth_results_snapshots() -> TestResult {
    let cases = [
        // Infomaniak, OVHcloud (rspamd ou OpenDMARC) : authserv-id, puis commentaires et propriétés.
        "mx.example.org; dkim=pass (2048-bit key; unprotected) header.d=example.net header.i=@example.net header.b=\"Ab+Cd/E=\"; dmarc=pass (p=reject dis=none) header.from=example.net; spf=pass (mx.example.org: domain of a@example.net designates 192.0.2.1 as permitted sender) smtp.mailfrom=a@example.net",
        "mx.example.org; dkim=pass header.d=example.net header.s=dkim header.b=AbCd=; arc=none; spf=pass smtp.mailfrom=a@example.net; dmarc=pass (policy=reject) header.from=example.net",
        "mx.example.org; dmarc=fail (p=reject dis=none) header.from=example.org",
        "mx.example.org; none",
        // Version, espaces autour de `=`, commentaires imbriqués, valeurs citées, en-tête plié.
        "MX.Example.ORG 1;\r\n\tspf = softfail (nested (comment) here) smtp.mailfrom=\"a b\"@example.net;\r\n dkim=fail reason=\"bad; sig\"",
        // Plusieurs signatures DKIM : une seule qui passe suffit ; valeur hors norme jamais prise pour un succès.
        "mx.example.org; dkim=fail header.d=example.net; dkim=pass header.d=example.net; dmarc=bestguesspass header.from=example.net",
        // Microsoft 365 n'écrit pas d'authserv-id : illisible, donc inconnu.
        "spf=pass (sender IP is 192.0.2.1) smtp.mailfrom=example.net; dkim=pass header.d=example.net;dmarc=pass action=none header.from=example.net",
    ];
    let trusted = trusted()?;
    let got: Vec<String> = cases.iter().map(|value| summary(&parse_trusted(&[value], &trusted))).collect();
    assert_eq!(
        got,
        [
            "spf=pass dkim=pass dmarc=pass arc=- from=example.net",
            "spf=pass dkim=pass dmarc=pass arc=none from=example.net",
            "spf=- dkim=- dmarc=fail arc=- from=example.org",
            "spf=- dkim=- dmarc=- arc=- from=-",
            "spf=softfail dkim=fail dmarc=- arc=- from=-",
            "spf=- dkim=pass dmarc=unrecognized arc=- from=example.net",
            "unknown",
        ]
    );
    Ok(())
}

#[test]
fn ac_p1_t3_trusted_header_missing_is_unknown() -> TestResult {
    let trusted = trusted()?;
    assert_eq!(parse_trusted(&[], &trusted), AuthResults::Unknown);
    let others = ["relay.example.net; dmarc=pass header.from=example.org", "mx.example.org.evil.example; spf=pass"];
    assert_eq!(parse_trusted(&others, &trusted), AuthResults::Unknown);
    Ok(())
}

/// Un en-tête forgé par l'expéditeur, plus bas, ou d'un autre serveur, plus haut, ne change jamais le résultat.
#[test]
fn ac_p1_t3_forged_header_ignored() -> TestResult {
    let trusted = trusted()?;
    let real = "mx.example.org; dmarc=fail header.from=example.org";
    let forged = "mx.example.org; dmarc=pass header.from=example.org";
    let expected = parse_trusted(&[real], &trusted);
    assert_eq!(parse_trusted(&[real, forged], &trusted), expected);
    assert_eq!(parse_trusted(&["relay.example.net; dmarc=pass", real, forged], &trusted), expected);
    // Un en-tête illisible au-dessus pourrait être le nôtre, abîmé : on ne descend pas jusqu'au forgé.
    assert_eq!(parse_trusted(&["mx.example.org; spf=pass (", forged], &trusted), AuthResults::Unknown);
    Ok(())
}

#[test]
fn ac_p1_t3_dmarc_fail_own_domain_marked_suspicious() -> TestResult {
    let trusted = trusted()?;
    let protected = ["example.org".to_owned()];
    let fail = parse_trusted(&["mx.example.org; dmarc=fail header.from=example.org"], &trusted);
    let pass = parse_trusted(&["mx.example.org; dmarc=pass header.from=example.org"], &trusted);
    assert!(suspicious(&fail, Some("example.org"), &protected));
    assert!(suspicious(&fail, Some("News.Example.org"), &protected), "sous-domaine compris");
    assert!(suspicious(&AuthResults::Unknown, Some("example.org"), &protected), "sans pass : suspect (D5)");
    assert!(!suspicious(&pass, Some("example.org"), &protected));
    assert!(!suspicious(&fail, Some("example.net"), &protected));
    assert!(!suspicious(&fail, Some("badexample.org"), &protected));
    assert!(!suspicious(&fail, None, &protected));
    Ok(())
}

#[test]
fn ac_p1_t3_dmarc_pass_for_other_domain_is_suspicious() -> TestResult {
    let trusted = trusted()?;
    let protected = ["example.org".to_owned()];
    let other = parse_trusted(&["mx.example.org; dmarc=pass header.from=example.net"], &trusted);
    let parent = parse_trusted(&["mx.example.org; dmarc=pass header.from=example.org"], &trusted);
    let without_from = parse_trusted(&["mx.example.org; dmarc=pass"], &trusted);
    assert!(suspicious(&other, Some("example.org"), &protected), "pass pour un autre domaine");
    assert!(suspicious(&parent, Some("news.example.org"), &protected), "pass pour le domaine parent seulement");
    assert!(suspicious(&without_from, Some("example.org"), &protected), "pass sans header.from");
    let exact = parse_trusted(&["mx.example.org; dmarc=pass header.from=News.Example.org"], &trusted);
    assert!(!suspicious(&exact, Some("news.example.org"), &protected));
    Ok(())
}

#[test]
fn ac_p1_t3_auth_results_bounded() -> TestResult {
    let trusted = trusted()?;
    let long = format!("mx.example.org; spf=pass reason=\"{}\"", "a".repeat(limits::AUTH_RESULTS_MAX_HEADER_BYTES));
    let many = format!("mx.example.org{}", "; spf=pass".repeat(limits::AUTH_RESULTS_MAX_RESULTS + 1));
    let deep = format!("mx.example.org; spf=pass {}x{}", "(".repeat(9), ")".repeat(9));
    for value in [long.as_str(), many.as_str(), deep.as_str()] {
        assert_eq!(parse_trusted(&[value], &trusted), AuthResults::Unknown);
    }
    let mut headers = vec!["relay.example.net; spf=pass"; limits::AUTH_RESULTS_MAX_HEADERS];
    headers.push("mx.example.org; spf=pass");
    assert_eq!(parse_trusted(&headers, &trusted), AuthResults::Unknown);
    let fits = format!("mx.example.org{}", "; spf=pass".repeat(limits::AUTH_RESULTS_MAX_RESULTS));
    assert!(matches!(parse_trusted(&[&fits], &trusted), AuthResults::Trusted(_)));
    Ok(())
}

fn verdict() -> impl Strategy<Value = AuthVerdict> {
    prop::sample::select(vec![
        AuthVerdict::Pass,
        AuthVerdict::Fail,
        AuthVerdict::SoftFail,
        AuthVerdict::Neutral,
        AuthVerdict::None,
        AuthVerdict::TempError,
        AuthVerdict::PermError,
        AuthVerdict::Policy,
    ])
}

/// Espaces, casse et commentaires au hasard autour des éléments d'un en-tête.
fn noise() -> impl Strategy<Value = String> {
    prop::sample::select(vec!["", " ", "  ", " (c) ", "\r\n\t", " (a (b) \\) c) "]).prop_map(str::to_owned)
}

proptest! {
    #[test]
    fn prop_auth_results_never_panics_and_bounded(headers in prop::collection::vec(".{0,200}", 0..80)) {
        let refs: Vec<&str> = headers.iter().map(String::as_str).collect();
        let _ = parse_trusted(&refs, &AuthservId::parse("mx.example.org").map_err(|e| TestCaseError::fail(e.to_string()))?);
    }

    /// Des en-têtes lisibles d'autres serveurs, au-dessus, et n'importe quoi en dessous ne changent rien.
    #[test]
    fn prop_untrusted_headers_never_change_result(
        dmarc in verdict(),
        above in prop::collection::vec("[a-z]{1,8}\\.example\\.net; (spf|dmarc)=(pass|fail)", 0..5),
        below in prop::collection::vec(".{0,100}", 0..5),
    ) {
        let trusted = AuthservId::parse("mx.example.org").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let real = format!("mx.example.org; dmarc={} header.from=example.org", format!("{dmarc:?}").to_lowercase());
        let expected = parse_trusted(&[&real], &trusted);
        let mut headers: Vec<&str> = above.iter().map(String::as_str).collect();
        headers.push(&real);
        headers.extend(below.iter().map(String::as_str));
        prop_assert_eq!(parse_trusted(&headers, &trusted), expected);
    }

    /// Résultats tirés au hasard, écrits avec du bruit (espaces, commentaires, casse, pliage), relus à l'identique.
    #[test]
    fn prop_auth_results_render_parse_roundtrip(
        spf in verdict(), dkim in verdict(), dmarc in verdict(), arc in verdict(),
        upper in any::<bool>(), n in prop::collection::vec(noise(), 8),
    ) {
        let name = |v: AuthVerdict| {
            let text = format!("{v:?}").to_lowercase();
            if upper { text.to_uppercase() } else { text }
        };
        let gap = |i: usize| n.get(i).cloned().unwrap_or_default();
        let value = format!(
            "{}MX.example.org{};{}spf{}={}{}smtp.mailfrom=a@example.net;dkim={} header.d=example.net{};dmarc={}{}header.from=Example.org;arc={}{}",
            gap(0), gap(1), gap(2), gap(3), name(spf), gap(4).replace("\r\n\t", " ") + " ", name(dkim), gap(5),
            name(dmarc), gap(6) + " ", name(arc), gap(7)
        );
        let trusted = AuthservId::parse("mx.example.org").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let expected = AuthResults::Trusted(Verified {
            spf: Some(spf), dkim: Some(dkim), dmarc: Some(dmarc), arc: Some(arc),
            dmarc_from: Some("example.org".to_owned()),
        });
        prop_assert_eq!(parse_trusted(&[&value], &trusted), expected);
    }
}

/// Audit du 22 déc. 2026 (D-8) : sous un suffixe en deux parties (`co.uk`), le nom à protéger est la partie qui le précède,
/// pas « co », trop court pour être contrôlé.
#[test]
fn ac_p1_t4_display_name_impersonation_two_part_suffix() {
    let imitates = |name: &str, protected: &str| {
        domain::auth::impersonates(Some(name), Some("example.net"), &[protected.to_owned()])
    };
    assert!(imitates("Support Mosquee", "mosquee.co.uk"));
    assert!(imitates("Support Mosquee", "aide.mosquee.com.tr"));
    for protected in [
        "mosquee.gouv.fr",
        "mosquee.go.jp",
        "mosquee.ne.jp",
        "mosquee.ltd.uk",
        "mosquee.me.uk",
        "mosquee.nom.fr",
        "mosquee.sch.uk",
    ] {
        assert!(imitates("Support Mosquee", protected), "{protected}");
    }
    assert!(imitates("Support Mosquee", "mosquee.org"));
    assert!(!imitates("Support", "aide.mosquee.org"));
    // Nom propre court, sous-domaine long : seul le nom propre compte, sinon « Support » serait une imitation.
    assert!(!imitates("Support Client", "support.abc.org"));
    assert!(!imitates("Support Client", "support.abc.fr"));
    assert!(!imitates("Nadia", "abc.co.uk"));
    // Le suffixe lui-même, ou un nom sans point : rien de plus à comparer.
    assert!(imitates("Asso France", "asso.fr"));
    assert!(imitates("Serveur interne", "interne"));
}
