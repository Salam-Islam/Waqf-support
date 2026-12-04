//! P0-T8a : seul `invitations::accept` donne le droit de créer un agent (relecture de sécurité de la PR #31, M1).

#[test]
fn ac_p0_t8a_accepted_invitation_only_from_accept() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/accepted_invitation_forged.rs");
    cases.compile_fail("tests/ui/accepted_invitation_literal.rs");
}
