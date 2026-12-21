//! P1-T10b : mentions `@nom` d'un collègue dans une note interne, reconnues parmi les membres de l'équipe seulement.

use domain::AgentId;
use domain::mention::mentions;
use uuid::Uuid;

#[test]
fn ac_p1_t10_mentions_found() {
    let id = |n: u128| AgentId::from_uuid(Uuid::from_u128(n)).unwrap();
    let members = [
        (id(1), "Youssef"),
        (id(2), "Nour"),
        (id(3), "Nour Amine"),
        (id(4), "Aïcha Benali"),
        (id(5), "عائشة"),
        (id(6), ""),
    ];
    let found = |text: &str| mentions(text, &members);
    // Le nom le plus long l'emporte, la casse ne compte pas, l'ordre est celui du texte, un nom une seule fois.
    assert_eq!(found("Merci @youssef et @Nour Amine, voir @Nour. @YOUSSEF"), [id(1), id(3), id(2)]);
    assert_eq!(found("@AÏCHA BENALI peux-tu voir ?"), [id(4)]);
    assert_eq!(found("سألتُ @عائشة اليوم"), [id(5)]);
    assert_eq!(found("(@Nour)"), [id(2)]);
    // Un nom suivi d'une lettre n'est pas ce nom ; une adresse email n'est pas une mention ; un nom vide ne vaut rien.
    assert_eq!(found("@Youssefa @Nourine"), []);
    assert_eq!(found("écrire à karim@youssef.example"), []);
    assert_eq!(found("@ @@ seul @"), []);
    assert_eq!(found("Fin de texte : @Nour"), [id(2)]);
    assert_eq!(mentions("@Youssef", &[]), []);
    // Au plus `NOTE_MENTIONS_MAX` personnes, les premières nommées.
    let many: Vec<(AgentId, String)> = (1..=12).map(|n| (id(n), format!("Agent{n:02}"))).collect();
    let many: Vec<(AgentId, &str)> = many.iter().map(|(a, n)| (*a, n.as_str())).collect();
    let text = (1..=12).fold(String::new(), |text, n| text + &format!("@Agent{n:02} "));
    assert_eq!(mentions(&text, &many), (1..=10).map(id).collect::<Vec<_>>());
}
