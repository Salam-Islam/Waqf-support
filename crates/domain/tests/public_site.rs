//! P2-T37a : les états de ce que le public trouve, tels qu'écrits en base et dans la page.

use domain::EmailAddress;
use domain::contact_form::DisposableDomains;
use domain::public_site::{FormState, HelpCenter, PublicBot};

#[test]
fn ac_p2_t37_help_center_state_is_read_back_or_refused() {
    for mode in HelpCenter::ALL {
        assert_eq!(HelpCenter::parse(mode.as_str()), Some(mode));
    }
    assert_eq!(HelpCenter::ALL.map(HelpCenter::as_str), ["off", "preview", "public"]);
    for unknown in ["", "ouvert", "Public"] {
        assert_eq!(HelpCenter::parse(unknown), None, "{unknown}");
    }
}

#[test]
fn ac_p2_t37_public_bot_state_is_read_back_or_refused() {
    for mode in PublicBot::ALL {
        assert_eq!(PublicBot::parse(mode.as_str()), Some(mode));
    }
    assert_eq!((PublicBot::ALL.map(PublicBot::as_str), PublicBot::default()), (["off", "live"], PublicBot::Off));
    for unknown in ["", "example", "Live"] {
        assert_eq!(PublicBot::parse(unknown), None, "{unknown}");
    }
}

/// Fermé, le formulaire garde la boîte choisie ; ouvert, il en a toujours une.
#[test]
fn ac_p2_t37_form_state_keeps_its_mailbox() -> Result<(), domain::EmailError> {
    let mailbox = EmailAddress::parse("aide@example.org")?;
    for (state, open, kept) in [
        (FormState::Open(mailbox.clone()), true, Some(&mailbox)),
        (FormState::Closed(Some(mailbox.clone())), false, Some(&mailbox)),
        (FormState::Closed(None), false, None),
    ] {
        assert_eq!((state.is_open(), state.mailbox()), (open, kept), "{state:?}");
    }
    Ok(())
}

/// La page montre les domaines retenus : en minuscules, une fois, dans l'ordre.
#[test]
fn ac_p2_t37_disposable_domains_are_shown_sorted() {
    let typed = ["Zed.example", "a.example", "zed.example"].map(str::to_owned);
    let shown = DisposableDomains::parse(&typed).map(|domains| domains.to_sorted());
    assert_eq!(shown, Ok(vec!["a.example".to_owned(), "zed.example".to_owned()]));
}
