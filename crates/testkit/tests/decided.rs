//! P0-T5c : le store n'écrit que des événements décidés par le domaine ; une décision ne se fabrique pas hors de `decide`.

#[test]
fn ac_p0_t5c_decided_only_from_decide() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/decided_outside_domain.rs");
}
