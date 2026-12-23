#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| waqf_fuzz::search(data));
