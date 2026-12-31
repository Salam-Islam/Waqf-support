//! Où l'application est installée (P2-T53d, e) : une simple machine ou un cluster, et le dépôt d'où elle vient. Sert seulement à montrer
//! la bonne commande et le bon lien ; tout ce qui s'affiche dans une commande est vérifié ici.

use domain::updates::Release;

/// Le dépôt d'origine, quand le serveur n'en dit pas d'autre.
const PROJECT: &str = "salam-islam/waqf-support";
/// Registre où la CI de ce dépôt, ou de sa copie, publie l'image sous le nom du dépôt.
const REGISTRY: &str = "ghcr.io/";
/// Secret du chart, sans réglage (`create-secrets.sh`).
const DEFAULT_SECRET: &str = "waqf-secrets";
const NAMESPACE_MAX_BYTES: usize = 63;
const SECRET_MAX_BYTES: usize = 253;
const SOURCE_MAX_BYTES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HostingError {
    #[error("espace de noms ou Secret du cluster illisible")]
    Cluster,
    #[error("nom d'image illisible (attendu : « ghcr.io/organisation/depot »)")]
    Source,
}

/// Le cluster où tourne l'application (`cluster` dans la configuration, écrit par le chart).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cluster {
    namespace: String,
    secret: String,
}

impl Cluster {
    /// # Errors
    /// Un nom que Kubernetes n'admet pas.
    pub fn new(namespace: &str, secret: &str) -> Result<Self, HostingError> {
        let plain = |text: &str, max: usize, dot: bool| {
            let known = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || (dot && b == b'.');
            let edge = |c: char| c.is_ascii_alphanumeric();
            (1..=max).contains(&text.len()) && text.bytes().all(known) && text.starts_with(edge) && text.ends_with(edge)
        };
        if !plain(namespace, NAMESPACE_MAX_BYTES, false) || !plain(secret, SECRET_MAX_BYTES, true) {
            return Err(HostingError::Cluster);
        }
        Ok(Self { namespace: namespace.to_owned(), secret: secret.to_owned() })
    }
}

/// La commande qui pose le mot de passe `name` d'une boîte (`SecretName`), et la clé de la phrase qui dit où la lancer.
pub(crate) fn mailbox_command(cluster: Option<&Cluster>, name: &str) -> (String, &'static str) {
    let Some(Cluster { namespace, secret }) = cluster else {
        return (format!("sudo bash /srv/waqf/stack/mailbox-secret.sh {name}"), "mailbox-secret-how");
    };
    let other = if secret == DEFAULT_SECRET { String::new() } else { format!("WAQF_SECRET_NAME={secret} ") };
    (format!("{other}bash deploy/helm/create-secrets.sh {namespace} --mailbox {name}"), "mailbox-secret-how-cluster")
}

/// Le dépôt GitHub d'où viennent les versions : le nôtre, ou la copie de l'organisation (P2-T54e).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source(String);

impl Default for Source {
    fn default() -> Self {
        Self(PROJECT.to_owned())
    }
}

impl Source {
    /// Le nom de l'image, `ghcr.io/organisation/depot`.
    ///
    /// # Errors
    /// Autre chose : le même nom sur GitHub, sans ce registre, peut être à n'importe qui.
    pub fn parse(text: &str) -> Result<Self, HostingError> {
        let text = text.strip_prefix(REGISTRY).ok_or(HostingError::Source)?;
        let (owner, name) = text.split_once('/').ok_or(HostingError::Source)?;
        let plain = |part: &str, more: &[u8]| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || more.contains(&b))
        };
        // « . » et « .. » mèneraient ailleurs que dans un dépôt.
        let dots = name.bytes().all(|b| b == b'.');
        if text.len() > SOURCE_MAX_BYTES || !plain(owner, b"") || !plain(name, b"._") || dots {
            return Err(HostingError::Source);
        }
        Ok(Self(text.to_owned()))
    }

    /// La page publique d'une version.
    pub(crate) fn notes(&self, release: Release) -> String {
        format!("https://github.com/{}/releases/tag/v{release}", self.0)
    }

    /// Le guide du cluster, tel qu'il est dans cette version.
    pub(crate) fn cluster_guide(&self, release: Release) -> String {
        format!("https://github.com/{}/blob/v{release}/docs/KUBERNETES.md", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{Cluster, Source, mailbox_command};
    use domain::updates::Release;

    type R = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn ac_p2_t53_cluster_names_checked_before_a_command() -> R {
        let command = |cluster: &Cluster| mailbox_command(Some(cluster), "mailbox-a").0;
        assert_eq!(
            command(&Cluster::new("support", "waqf-secrets")?),
            "bash deploy/helm/create-secrets.sh support --mailbox mailbox-a"
        );
        assert_eq!(
            command(&Cluster::new("s2", "secret-2.nom")?),
            "WAQF_SECRET_NAME=secret-2.nom bash deploy/helm/create-secrets.sh s2 --mailbox mailbox-a"
        );
        let (long, longest) = ("a".repeat(63), "a".repeat(253));
        assert!(Cluster::new(&long, &longest).is_ok());
        for (namespace, secret) in [
            ("", "s"),
            ("n", ""),
            ("n;ls", "s"),
            ("n", "s ls"),
            ("n-1.b", "s"),
            ("-n", "s"),
            ("n-", "s"),
            ("n", "s."),
            ("N", "s"),
            (&"a".repeat(64), "s"),
            ("n", &"a".repeat(254)),
        ] {
            assert!(Cluster::new(namespace, secret).is_err(), "{namespace:?} {secret:?}");
        }
        Ok(())
    }

    #[test]
    fn ac_p2_t53_links_follow_the_source() -> R {
        let release = Release::parse("1.2.3")?;
        for (text, repo) in [
            ("ghcr.io/autre-asso/mon.support", "autre-asso/mon.support"),
            ("ghcr.io/Autre-Asso/Mon_Support", "Autre-Asso/Mon_Support"),
        ] {
            let source = Source::parse(text)?;
            assert_eq!(source.notes(release), format!("https://github.com/{repo}/releases/tag/v1.2.3"));
            assert_eq!(
                source.cluster_guide(release),
                format!("https://github.com/{repo}/blob/v1.2.3/docs/KUBERNETES.md")
            );
        }
        assert_eq!(Source::default(), Source::parse("ghcr.io/salam-islam/waqf-support")?);
        let long = |chars: usize| format!("ghcr.io/a/{}", "b".repeat(chars));
        assert!(Source::parse(&long(198)).is_ok() && Source::parse(&long(199)).is_err());
        for wrong in [
            "",
            "a/b",
            "registry.example.org/a/b",
            "ghcr.io/a",
            "ghcr.io/a/",
            "ghcr.io//b",
            "ghcr.io/a/b/c",
            "ghcr.io/a/..",
            "ghcr.io/a/.",
            "ghcr.io/a b/c",
            "ghcr.io/a_b/c",
            "ghcr.io/a/b?c",
            "ghcr.io/a/b\"c",
        ] {
            assert!(Source::parse(wrong).is_err(), "{wrong:?}");
        }
        Ok(())
    }
}
