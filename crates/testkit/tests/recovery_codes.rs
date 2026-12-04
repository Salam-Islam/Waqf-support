//! P0-T8b3b (relecture de la PR #45) : les codes de récupération ne s'émettent que pour un agent prouvé, celui que
//! crée l'invitation acceptée (`NewAgent`) ou celui d'une session vérifiée (`Principal`), jamais pour un `AgentId` pris
//! dans la requête.

#[test]
fn ac_p0_t8b_recovery_codes_owner_from_proof() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/new_agent_forged.rs");
    cases.compile_fail("tests/ui/new_agent_literal.rs");
}
