//! P1-T25d (ADR 0021 et 0030) : la voix en texte contre un faux serveur HTTP local, au format `/audio/transcriptions` d'OpenAI.

use std::time::Duration;

use ai::llm::LlmError;
use ai::openai::{ConfigError, Endpoint, Reach, Relay};
use ai::profile::Hosting;
use ai::speech::{Fields, Transcriber, Transcriptions};
use domain::Locale;
use domain::voice::Clip;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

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

/// Une connexion : lit la requête jusqu'à la fin du formulaire, rend `answer` ou se tait.
async fn serve(answer: Option<(&'static str, &'static str)>) -> R<(u16, JoinHandle<Vec<u8>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let seen = tokio::spawn(async move {
        let mut seen = Vec::new();
        let Ok((mut socket, _)) = listener.accept().await else { return seen };
        while !seen.ends_with(b"--\r\n") && socket.read_buf(&mut seen).await.is_ok_and(|n| n > 0) {}
        let Some((status, body)) = answer else {
            tokio::time::sleep(Duration::from_secs(5)).await;
            return seen;
        };
        let head = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n\r\n", body.len());
        let _ = socket.write_all(format!("{head}{body}").as_bytes()).await;
        seen
    });
    Ok((port, seen))
}

fn local(port: u16, fields: Fields, wait: Duration) -> R<Transcriptions> {
    let endpoint = Endpoint::parse(&format!("http://127.0.0.1:{port}/v1"))?;
    Ok(Transcriptions::new((Hosting::Local, wait), endpoint, "petit", None, Reach::Direct, fields)?)
}

fn clip() -> R<Clip> {
    Ok(Clip::parse(wav(16_000, 900))?)
}

const WAIT: Duration = Duration::from_secs(5);

/// Le champ `name` du formulaire, tel qu'envoyé.
fn part<'a>(form: &'a str, name: &str) -> Option<&'a str> {
    form.split_once(&format!("name=\"{name}\"\r\n\r\n"))?.1.split("\r\n").next()
}

#[tokio::test]
async fn ac_p1_t25_voice_is_sent_in_the_common_format() -> R {
    let (port, seen) = serve(Some(("200 OK", r#"{"text":" Passe à Sarah."}"#))).await?;
    let heard =
        local(port, Fields::COMMON, WAIT)?.transcribe(&clip()?, &Locale::parse("fr")?, "Résoudre.\r\nBot").await;
    assert_eq!(heard.as_deref(), Ok(" Passe à Sarah."));
    let seen = seen.await?;
    let sound = wav(16_000, 900);
    assert!(seen.windows(sound.len()).any(|bytes| bytes == sound), "le son arrive entier");
    let form = String::from_utf8_lossy(&seen).to_string();
    let head = form.to_lowercase();
    assert!(form.starts_with("POST /v1/audio/transcriptions HTTP/1.1\r\n"), "{head}");
    assert!(head.contains("content-type: multipart/form-data; boundary=") && !head.contains("authorization"));
    assert_eq!((part(&form, "model"), part(&form, "language")), (Some("petit"), Some("fr")));
    assert_eq!(part(&form, "prompt"), Some("Résoudre.  Bot"), "sur une ligne");
    assert!(form.contains("name=\"file\"; filename=\"ordre.wav\"\r\ncontent-type: audio/wav\r\n\r\nRIFF"));
    Ok(())
}

/// Un serveur qui nomme autrement ces champs, ou n'en veut pas : un réglage, le même code.
#[tokio::test]
async fn ac_p1_t25_voice_fields_follow_the_server() -> R {
    let other = Fields { language: Some("languages[]"), hints: Some("context_bias") };
    for (fields, hints, wanted) in [
        (other, "Bot", [None, Some("ar"), None, Some("Bot")]),
        (Fields { language: None, hints: None }, "Bot", [None; 4]),
        (Fields::COMMON, "", [Some("ar"), None, None, None]),
    ] {
        let (port, seen) = serve(Some(("200 OK", r#"{"text":"نعم"}"#))).await?;
        local(port, fields, WAIT)?.transcribe(&clip()?, &Locale::parse("ar")?, hints).await?;
        let form = String::from_utf8_lossy(&seen.await?).to_string();
        assert_eq!(["language", "languages[]", "prompt", "context_bias"].map(|name| part(&form, name)), wanted);
    }
    let (port, seen) = serve(Some(("200 OK", r#"{"text":"a"}"#))).await?;
    local(port, Fields::COMMON, WAIT)?
        .transcribe(&clip()?, &Locale::parse("fr")?, &format!("à{}ordre", "é".repeat(395)))
        .await?;
    let form = String::from_utf8_lossy(&seen.await?).to_string();
    assert_eq!(
        part(&form, "prompt"),
        Some(format!("{}ordre", "é".repeat(395)).as_str()),
        "400 caractères, la fin gardée"
    );
    Ok(())
}

#[tokio::test]
async fn ac_p1_t25_voice_failures_are_typed() -> R {
    for (answer, error) in [
        (("503 Busy", ""), LlmError::Unavailable),
        (("401 No", ""), LlmError::KeyRefused),
        (("400 Bad", "{}"), LlmError::Rejected),
        (("500 Oops", "{}"), LlmError::Interrupted),
        (("200 OK", "pas du json"), LlmError::Malformed),
        (("200 OK", r#"{"error":"fichier"}"#), LlmError::Malformed),
    ] {
        let (port, _seen) = serve(Some(answer)).await?;
        let heard = local(port, Fields::COMMON, WAIT)?.transcribe(&clip()?, &Locale::parse("fr")?, "").await;
        assert_eq!(heard, Err(error), "{answer:?}");
    }
    let (port, _seen) = serve(None).await?;
    let slow = local(port, Fields::COMMON, Duration::from_millis(200))?;
    assert_eq!(slow.transcribe(&clip()?, &Locale::parse("fr")?, "").await, Err(LlmError::Timeout));
    Ok(())
}

/// Un son qui porterait la marque entre deux champs ne part pas.
#[tokio::test]
async fn ac_p1_t25_voice_cannot_cut_the_form() -> R {
    let (port, seen) = serve(Some(("200 OK", r#"{"text":"a"}"#))).await?;
    let model = local(port, Fields::COMMON, WAIT)?;
    model.transcribe(&clip()?, &Locale::parse("fr")?, "").await?;
    let form = String::from_utf8_lossy(&seen.await?).to_string();
    let mark = form.split("boundary=").nth(1).and_then(|rest| rest.split("\r\n").next()).ok_or("marque")?;
    let mut sound = wav(16_000, 900);
    sound.splice(100..100 + mark.len(), mark.bytes());
    let heard = model.transcribe(&Clip::parse(sound)?, &Locale::parse("fr")?, "").await;
    assert_eq!(heard, Err(LlmError::Malformed));
    Ok(())
}

/// ADR 0030 : serveur local, serveur dédié ou API externe, le même adaptateur ; un tiers exige https, une clé et le relais.
#[test]
fn ac_p1_t25_voice_place_is_a_setting() -> R {
    let build = |hosting, url: &str, key: Option<&str>, reach| {
        let key = key.map(str::to_owned);
        Endpoint::parse(url).and_then(|url| Transcriptions::new((hosting, WAIT), url, "m", key, reach, Fields::COMMON))
    };
    let relay = || Relay::parse("http://relay:3128").map(Reach::Relay);
    for near in ["http://127.0.0.1:8080/v1", "http://voix:8080/v1", "https://voix/v1"] {
        assert!(build(Hosting::Local, near, None, Reach::Direct).is_ok(), "{near}");
    }
    let far = "https://ia.example.org/v1";
    let outside = build(Hosting::External, far, Some("cle-de-test"), relay()?)?;
    assert!(!format!("{outside:?}").contains("cle-de-test"));
    for (hosting, key, reach, error) in [
        (Hosting::External, None, relay()?, ConfigError::ExternalNeedsHttpsAndKey),
        (Hosting::External, Some("cle"), Reach::Direct, ConfigError::ExternalNeedsRelay),
        (Hosting::Local, None, Reach::Direct, ConfigError::LocalNeedsLocalAddress),
    ] {
        assert_eq!(build(hosting, far, key, reach).err(), Some(error));
    }
    Ok(())
}
