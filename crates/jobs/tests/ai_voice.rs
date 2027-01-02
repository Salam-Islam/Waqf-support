//! P1-T25d : une voix à la fois, et un échec sans détail pour la page.

use ai::llm::LlmError;
use ai::speech::Transcriber;
use domain::Locale;
use domain::parole_menu::Unread;
use domain::voice::Clip;
use jobs::ai_voice::Listener;
use tokio::sync::{Notify, Semaphore};

type R = Result<(), Box<dyn std::error::Error>>;

/// Un son de `samples` mesures au niveau `level`.
fn wav(samples: usize, level: i16) -> Vec<u8> {
    let bytes = u32::try_from(samples * 2).unwrap_or(0);
    let mut wav = b"RIFF".to_vec();
    wav.extend((bytes + 36).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data");
    wav.extend(bytes.to_le_bytes());
    wav.extend(level.to_le_bytes().repeat(samples));
    wav
}

/// Répond quand le test le permet.
struct Slow {
    started: Notify,
    answer: Semaphore,
    said: Result<&'static str, LlmError>,
}

impl Transcriber for &Slow {
    async fn transcribe(&self, _: &Clip, lang: &Locale, hints: &str) -> Result<String, LlmError> {
        self.started.notify_one();
        let _ = self.answer.acquire().await;
        self.said.map(|said| format!("{said} {} {hints}", lang.as_str()))
    }
}

fn slow(said: Result<&'static str, LlmError>) -> Slow {
    Slow { started: Notify::new(), answer: Semaphore::new(0), said }
}

#[tokio::test]
async fn ac_p1_t25_one_voice_at_a_time() -> R {
    let model = slow(Ok("résoudre"));
    let (listener, clip, fr) = (Listener::new(&model), Clip::parse(wav(16_000, 900))?, Locale::parse("fr")?);
    let second = async {
        model.started.notified().await;
        let second = listener.hear(&clip, &fr, "Bot").await;
        model.answer.add_permits(2);
        second
    };
    let (first, second) = tokio::join!(listener.hear(&clip, &fr, "Bot"), second);
    assert_eq!((first.as_deref(), second), (Ok("résoudre fr Bot"), Err(Unread::Busy)));
    assert!(listener.hear(&clip, &fr, "").await.is_ok(), "la place est rendue");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t25_voice_failure_says_no_more() -> R {
    let model = slow(Err(LlmError::Unavailable));
    model.answer.add_permits(1);
    let heard = Listener::new(&model).hear(&Clip::parse(wav(16_000, 900))?, &Locale::parse("fr")?, "").await;
    assert_eq!(heard, Err(Unread::Failed));
    Ok(())
}
