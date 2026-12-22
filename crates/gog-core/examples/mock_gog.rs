//! Serves the test double of GOG for manual and pseudo-terminal tests.
//! Usage: mock_gog [PORT]

#[path = "../tests/mock/mod.rs"]
mod mock;

#[tokio::main]
async fn main() {
    let port = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(0);
    println!("{}", mock::Mock::new().serve(port).await);
    std::future::pending::<()>().await;
}
