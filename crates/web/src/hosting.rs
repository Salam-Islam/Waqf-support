//! Où l'application est installée (P2-T53d) : une simple machine ou un cluster. Sert seulement à montrer la bonne commande ; tout ce qui
//! s'affiche dans une commande est vérifié ici.

/// Secret du chart, sans réglage (`create-secrets.sh`).
const DEFAULT_SECRET: &str = "waqf-secrets";
const NAMESPACE_MAX_BYTES: usize = 63;
const SECRET_MAX_BYTES: usize = 253;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HostingError {
    #[error("espace de noms ou Secret du cluster illisible")]
    Cluster,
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

#[cfg(test)]
mod tests {
    use super::{Cluster, mailbox_command};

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
}
