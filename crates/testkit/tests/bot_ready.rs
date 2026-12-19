//! P5-T1b : seule la vérification crée un bot « prêt » (X14) ; aucun décodage ni littéral ne le peut.

#[test]
fn ac_p5_t1_ready_only_from_validator() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/bot_ready_forged.rs");
}
