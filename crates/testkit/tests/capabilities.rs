//! P0-T4 : le compilateur refuse de fabriquer ou de copier une capacité hors de `domain::authz`.

#[test]
fn ac_p0_t4_capability_cannot_be_built_outside_authz() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/capability_outside_authz.rs");
    cases.compile_fail("tests/ui/principal_literal.rs");
}

#[test]
fn ac_p0_t4_capability_cannot_be_cloned() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/capability_not_clone.rs");
}

#[test]
fn ac_p1_t1_open_requires_ingest_capability() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/ingest_capability_forged.rs");
}

#[test]
fn ac_p1_t9c_record_send_requires_worker_capability() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/record_send_capability_forged.rs");
}
