//! Garde de lecture sous la connexion IMAP (condition D de l'architecte). async-imap réserve la place d'un littéral
//! `{N}` dès qu'il est annoncé, jusqu'à 512 Mio : un serveur qui ment sur la taille d'un email ferait réserver bien plus
//! que la limite. La garde suit les littéraux du flux et coupe la connexion si l'un dépasse `MAX_RAW_EMAIL_BYTES`, ou
//! si une commande lit plus que `MAX_RAW_EMAIL_BYTES + IMAP_RESPONSE_SLACK_BYTES`. Elle ne regarde jamais le contenu
//! des emails (elle saute les littéraux).

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use domain::limits;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Où en est la lecture d'un éventuel en-tête de littéral `{N}\r\n`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scan {
    Text,
    /// Après `{` : chiffres lus (valeur, au moins un chiffre ?).
    Digits(u64, bool),
    /// Après `}` : `\r` attendu.
    Closed(u64),
    /// Après `\r` : `\n` attendu.
    Cr(u64),
    /// Dans un littéral : octets restants, sautés sans être examinés.
    Literal(u64),
}

#[derive(Debug)]
pub struct Guard<S> {
    inner: S,
    scan: Scan,
    /// Octets lus depuis le dernier `reset`.
    read: u64,
    tripped: bool,
}

fn bound(bytes: usize) -> u64 {
    u64::try_from(bytes).unwrap_or(u64::MAX)
}

impl<S> Guard<S> {
    pub fn new(inner: S) -> Self {
        Self { inner, scan: Scan::Text, read: 0, tripped: false }
    }

    /// Avant chaque commande : le budget de lecture repart de zéro.
    pub fn reset(&mut self) {
        self.read = 0;
    }

    /// La garde a coupé : la connexion est inutilisable, et l'email en cours trop gros.
    pub fn tripped(&self) -> bool {
        self.tripped
    }

    /// Examine les octets reçus ; `false` si une limite est dépassée.
    fn inspect(&mut self, mut bytes: &[u8]) -> bool {
        self.read = self.read.saturating_add(bound(bytes.len()));
        if self.read > bound(limits::MAX_RAW_EMAIL_BYTES.saturating_add(limits::IMAP_RESPONSE_SLACK_BYTES)) {
            return false;
        }
        while let Some((&byte, rest)) = bytes.split_first() {
            if let Scan::Literal(remaining) = self.scan {
                let skip = usize::try_from(remaining).unwrap_or(usize::MAX).min(bytes.len());
                let left = remaining.saturating_sub(bound(skip));
                self.scan = if left == 0 { Scan::Text } else { Scan::Literal(left) };
                bytes = bytes.get(skip..).unwrap_or_default();
                continue;
            }
            self.scan = match (self.scan, byte) {
                (Scan::Digits(n, _), b'0'..=b'9') => {
                    Scan::Digits(n.saturating_mul(10).saturating_add(u64::from(byte - b'0')), true)
                }
                (Scan::Digits(n, true), b'}') => Scan::Closed(n),
                (Scan::Closed(n), b'\r') => Scan::Cr(n),
                (Scan::Cr(n), b'\n') if n > bound(limits::MAX_RAW_EMAIL_BYTES) => return false,
                (Scan::Cr(0), b'\n') => Scan::Text,
                (Scan::Cr(n), b'\n') => Scan::Literal(n),
                (_, b'{') => Scan::Digits(0, false),
                _ => Scan::Text,
            };
            bytes = rest;
        }
        true
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Guard<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.tripped {
            return Poll::Ready(Err(io::Error::from(io::ErrorKind::InvalidData)));
        }
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.inner).poll_read(cx, buf))?;
        let fresh = buf.filled().get(before..).unwrap_or_default();
        if !self.inspect(fresh) {
            self.tripped = true;
            // Rien de ce qui a été reçu n'est rendu à async-imap.
            buf.set_filled(before);
            return Poll::Ready(Err(io::Error::from(io::ErrorKind::InvalidData)));
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Guard<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
