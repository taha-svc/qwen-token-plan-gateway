//! The fake Token Plan from the Rust tests (`tests/common`) as a standalone server, for the
//! browser tests and `make dev`. It answers with responses recorded from the live API and
//! expects the upstream key `sk-sp-test-upstream-key`; result links point back at itself, so the
//! gateway needs `TPG_RESULT_HOSTS=127.0.0.1`.
//!
//!     cargo run --example fake_token_plan -- 127.0.0.1:18791

// why: one fake for every test. The browser tests drive the same upstream behaviour the Rust
// e2e tests assert on, so the two suites can't drift apart.
#[path = "../tests/common/mod.rs"]
mod common;

#[tokio::main]
async fn main() {
    let addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:18791".into());
    let (_fake, addr) = common::spawn_fake_on(&addr).await;
    println!(
        "fake Token Plan listening on http://{addr} (upstream key {})",
        common::UPSTREAM_KEY
    );
    std::future::pending::<()>().await;
}
