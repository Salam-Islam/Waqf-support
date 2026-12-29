//! P6-T2b2 : ce que l'IA lit d'une source, et ce qu'elle en cite. Textes inventés.

use domain::article::{ArticleTitle, ArticleVersion};
use domain::bulletin::BulletinText;
use domain::response::{AllowedLinks, ResponseText, ResponseTitle, TextKind};
use domain::source::{ArticlePart, Source};
use domain::{ArticleId, BulletinId, Locale, ResponseId};
use uuid::Uuid;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ID: &str = "0190a8f0-0000-7000-8000-000000000002";

/// Une section dit son article, son chemin et son numéro, montre son propre texte au sommaire et s'annonce comme un extrait.
#[test]
fn ac_p6_t2_source_tells_what_it_is() -> R {
    let fr = Locale::parse("fr")?;
    let article = |section, heading: &str| -> R<Source> {
        let part = ArticlePart { heading: heading.into(), text: "Intro.\n\nBranchez.".into(), own: "Branchez.".into() };
        let place = (ArticleId::parse(ID)?, ArticleVersion::new(1)?, section);
        Ok(Source::article(place, fr, &ArticleTitle::parse("Boîtier")?, part))
    };
    let told = |s: &Source| (s.id().to_string(), s.title().to_owned(), s.subject().to_owned(), s.is_extract());
    let section = article(Some(3), "Allumer")?;
    assert_eq!(told(&section), (format!("{ID}#3"), "Boîtier › Allumer".into(), "Branchez.".into(), true));
    assert_eq!((section.text(), section.lang()), ("Intro.\n\nBranchez.", fr));
    assert_eq!(told(&article(None, "")?), (ID.into(), "Boîtier".into(), "Branchez.".into(), false));

    let text = BulletinText::parse("Écran noir", "Nous cherchons.", "Redémarrez.")?;
    let bulletin = Source::bulletin(BulletinId::parse(ID)?, fr, &text);
    let body = "Nous cherchons.\nRedémarrez.";
    assert_eq!(told(&bulletin), (ID.into(), "Incident en cours : Écran noir".into(), body.into(), false));
    assert_eq!(bulletin.text(), body);

    let (title, text) = (
        ResponseTitle::parse("Mot de passe")?,
        ResponseText::parse("Cliquez.", TextKind::Common, &AllowedLinks::default())?,
    );
    let response = Source::response(ResponseId::from_uuid(Uuid::parse_str(ID)?)?, fr, &title, &text);
    assert_eq!(told(&response), (ID.into(), "Mot de passe".into(), "Cliquez.".into(), false));
    // Le texte ne part pas au journal.
    assert_eq!(format!("{response:?}"), format!("Source({ID}, fr, 8 octets)"));
    Ok(())
}
