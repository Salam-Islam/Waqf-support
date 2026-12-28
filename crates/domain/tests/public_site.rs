//! P2-T37a : les états de ce que le public trouve, tels qu'écrits en base et dans la page.

use domain::public_site::HelpCenter;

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
