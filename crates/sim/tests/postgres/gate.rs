//! Panne brutale au milieu du vrai code : un relais TCP entre le « processus » simulé et PostgreSQL, qui compte les
//! ordres SQL exécutés (préparer un ordre ne compte pas : rien ne change en base). Au n-ième, le relais ne répond plus et le dit : l'appelant
//! abandonne le futur en cours (le processus est mort) puis coupe les connexions. L'ordre fatal est perdu avant
//! d'arriver (`Lost`), ou exécuté sans que sa réponse revienne (`Unanswered`, le cas délicat d'un COMMIT). Le même relais
//! sait aussi seulement le retenir (`Held`, P2-T1c2) : le processus est vivant, son ordre part quand l'appelant le dit.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use sqlx::postgres::{PgConnectOptions, PgSslMode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    Lost,
    Unanswered,
    /// Retenu avant d'arriver, transaction ouverte et verrous gardés, jusqu'à `Gate::release`.
    Held,
}

#[derive(Debug, Clone, Copy)]
pub struct Kill {
    pub statement: u32,
    pub fate: Fate,
}

#[derive(Default)]
struct Shared {
    kill: Mutex<Option<Kill>>,
    seen: AtomicU32,
    dead: Notify,
    released: Notify,
    /// SQLSTATE de chaque erreur rendue par la base.
    refusals: Mutex<Vec<String>>,
}

impl Shared {
    /// Compte un ordre ; `Some` : c'est le dernier de ce processus.
    fn count(&self) -> Option<Fate> {
        let seen = self.seen.fetch_add(1, Ordering::SeqCst) + 1;
        let kill = self.kill.lock().map(|k| *k).unwrap_or_default();
        kill.filter(|k| k.statement == seen).map(|k| k.fate)
    }
}

/// Le relais d'un processus. Le lâcher coupe toutes ses connexions.
pub struct Gate {
    shared: Arc<Shared>,
    port: u16,
    task: JoinHandle<()>,
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Gate {
    pub async fn open(server: &PgConnectOptions) -> Result<Self, Error> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared::default());
        let (state, host, upstream) = (shared.clone(), server.get_host().to_owned(), server.get_port());
        let task = tokio::spawn(async move {
            let mut links = JoinSet::new();
            while let Ok((client, _)) = listener.accept().await {
                let (state, host) = (state.clone(), host.clone());
                // Une connexion coupée d'un côté finit sa tâche ; l'autre côté le voit, comme sans relais.
                links.spawn(async move { drop(relay(client, (host.as_str(), upstream), &state).await) });
            }
        });
        Ok(Self { shared, port, task })
    }

    /// Les mêmes options, par le relais.
    pub fn through(&self, server: &PgConnectOptions) -> PgConnectOptions {
        server.clone().host("127.0.0.1").port(self.port).ssl_mode(PgSslMode::Disable)
    }

    /// Prévoit la mort du processus au n-ième ordre à partir de maintenant (`None` : aucune).
    pub fn arm(&self, kill: Option<Kill>) {
        self.shared.seen.store(0, Ordering::SeqCst);
        if let Ok(mut armed) = self.shared.kill.lock() {
            *armed = kill;
        }
    }

    pub fn statements(&self) -> u32 {
        self.shared.seen.load(Ordering::SeqCst)
    }

    /// Rend la main quand l'ordre fatal est passé, ou retenu.
    pub async fn dead(&self) {
        self.shared.dead.notified().await;
    }

    /// Laisse partir l'ordre retenu.
    pub fn release(&self) {
        self.shared.released.notify_one();
    }

    /// Les erreurs SQL reçues depuis le dernier appel, même celles que le code testé a avalées.
    pub fn refusals(&self) -> Vec<String> {
        self.shared.refusals.lock().map(|mut r| std::mem::take(&mut *r)).unwrap_or_default()
    }
}

/// Un message du protocole : son type et tout son contenu, en-tête compris.
async fn message(from: &mut TcpStream) -> Result<(u8, Vec<u8>), Error> {
    let mut head = [0_u8; 5];
    from.read_exact(&mut head).await?;
    let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
    // La longueur annoncée se compte elle-même (4 octets), pas le type.
    let mut content = vec![0; usize::try_from(length)?.checked_sub(4).ok_or("message trop court")?];
    from.read_exact(&mut content).await?;
    Ok((head[0], [head.as_slice(), &content].concat()))
}

async fn relay(mut client: TcpStream, server: (&str, u16), shared: &Shared) -> Result<(), Error> {
    let mut server = TcpStream::connect(server).await?;
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    // Le message d'ouverture n'a pas de type : longueur, puis contenu.
    let mut head = [0_u8; 4];
    client.read_exact(&mut head).await?;
    let mut startup =
        vec![0; usize::try_from(u32::from_be_bytes(head))?.checked_sub(4).ok_or("ouverture trop courte")?];
    client.read_exact(&mut startup).await?;
    server.write_all(&[head.as_slice(), &startup].concat()).await?;
    answer(&mut server, &mut client, true, shared).await?;
    let (mut batch, mut executes) = (Vec::new(), false);
    loop {
        let (kind, content) = message(&mut client).await?;
        batch.extend(content);
        // Rien ne part avant la fin du lot : un ordre perdu l'est en entier.
        executes |= matches!(kind, b'E' | b'Q');
        let ends = matches!(kind, b'S' | b'Q');
        if !ends && kind != b'X' {
            continue;
        }
        let mut fate = if ends && executes { shared.count() } else { None };
        executes = false;
        if fate == Some(Fate::Lost) {
            return stay_silent(shared).await;
        }
        if fate == Some(Fate::Held) {
            shared.dead.notify_one();
            shared.released.notified().await;
            fate = None;
        }
        server.write_all(&batch).await?;
        batch.clear();
        if ends {
            answer(&mut server, &mut client, fate.is_none(), shared).await?;
        }
        if fate.is_some() {
            return stay_silent(shared).await;
        }
    }
}

/// Transmet la réponse jusqu'à « prêt pour l'ordre suivant » (`Z`) ; la jette si `deliver` est faux. Pendant l'ouverture,
/// une demande d'authentification attend la réponse du client.
async fn answer(server: &mut TcpStream, client: &mut TcpStream, deliver: bool, shared: &Shared) -> Result<(), Error> {
    loop {
        let (kind, content) = message(server).await?;
        if deliver {
            client.write_all(&content).await?;
        }
        if kind == b'Z' {
            return Ok(());
        }
        if kind == b'E'
            && let Ok(mut refusals) = shared.refusals.lock()
        {
            refusals.push(sqlstate(&content));
        }
        let asked = content.get(5..9) != Some(&[0, 0, 0, 0]) && content.get(5..9) != Some(&[0, 0, 0, 12]);
        if kind == b'R' && asked {
            let (_, reply) = message(client).await?;
            server.write_all(&reply).await?;
        }
    }
}

/// Le champ `C` (SQLSTATE) d'un message d'erreur : des champs à une lettre, chacun fini par un octet nul.
fn sqlstate(content: &[u8]) -> String {
    let fields = content.get(5..).unwrap_or_default().split(|byte| *byte == 0);
    let code = fields.filter_map(|field| field.strip_prefix(b"C")).next().unwrap_or(b"inconnue");
    String::from_utf8_lossy(code).into_owned()
}

/// Le processus est mort : les connexions restent ouvertes, muettes, jusqu'à ce que l'appelant lâche le relais.
async fn stay_silent(shared: &Shared) -> Result<(), Error> {
    shared.dead.notify_one();
    std::future::pending().await
}
