#![no_main]

#[path = "../src/article.rs"]
mod article;

libfuzzer_sys::fuzz_target!(|data: &[u8]| article::article_html(data));
