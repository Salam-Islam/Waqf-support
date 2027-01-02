//! Un ordre dit à voix haute, mis par écrit par le modèle de `[voice]` (P1-T25d, ADR 0021). Appelé par la page qui attend, une voix à la
//! fois. Ni la voix ni le texte ne sont gardés ; l'échec journalisé ne porte que son type.

use ai::speech::Transcriber;
use domain::Locale;
use domain::parole_menu::Unread;
use domain::voice::Clip;
use tokio::sync::Mutex;

pub struct Listener<T> {
    model: T,
    /// Une voix à la fois : un petit serveur n'en écoute pas deux.
    turn: Mutex<()>,
}

impl<T: Transcriber + Sync> Listener<T> {
    pub fn new(model: T) -> Self {
        Self { model, turn: Mutex::new(()) }
    }

    pub async fn hear(&self, clip: &Clip, lang: &Locale, hints: &str) -> Result<String, Unread> {
        let Ok(_turn) = self.turn.try_lock() else { return Err(Unread::Busy) };
        self.model.transcribe(clip, lang, hints).await.map_err(|error| {
            tracing::warn!(%error, "voix de « Demander » non mise par écrit");
            Unread::Failed
        })
    }
}
