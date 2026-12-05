//! P1-T9c : le `Message-ID` cherché dans « Envoyés » est celui que l'application a écrit, jamais un texte tiers : il est
//! reparsé à la frontière et ne contient que ce qui est sûr dans une commande IMAP.

use domain::mailbox::SentMessageId;

const UUID: &str = "0190a8f0-0000-7000-8000-0000000000e1";

#[test]
fn ac_p1_t9c_sent_message_id_accepts_what_the_app_writes() {
    for text in [format!("<{UUID}@reply.example.org>"), format!("<{}@Reply-1.Example.ORG>", UUID.replace('-', ""))] {
        assert_eq!(SentMessageId::parse(&text).map(|id| id.as_str().to_owned()).as_deref(), Ok(text.as_str()));
    }
}

#[test]
fn ac_p1_t9c_sent_message_id_refuses_anything_that_could_alter_an_imap_command() {
    let long_domain = format!("{}.example.org", "a".repeat(260));
    let hostile = [
        String::new(),
        UUID.to_owned(),
        format!("{UUID}@reply.example.org"),
        format!("<{UUID}@reply.example.org"),
        format!("<{UUID}@reply.example.org> ALL"),
        format!("<{UUID}@reply.example.org>\r\n"),
        format!("<{UUID}@reply.example.org\">"),
        format!("<{UUID}@reply\\.example.org>"),
        format!("<{UUID}@reply example.org>"),
        format!("<{UUID}@reply.example.org)>"),
        format!("<{UUID}@{{4}}.org>"),
        format!("<{UUID}@*.org>"),
        format!("<{UUID}@réponse.example.org>"),
        format!("<{UUID}@.example.org>"),
        format!("<{UUID}@>"),
        format!("<{UUID}@{long_domain}>"),
        "<abc@reply.example.org>".to_owned(),
        "<client-1@example.net>".to_owned(),
        format!("<{UUID}@a@b.org>"),
    ];
    for text in hostile {
        assert!(SentMessageId::parse(&text).is_err(), "{text:?}");
    }
}
