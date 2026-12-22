//! Starts comet with an invalid token and shows whether it listens.
//! Usage: comet PROGRAM DIR
use gog_core::{auth::Token, paths::Paths};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let program = args.next().expect("program");
    let paths = Paths::under(std::path::Path::new(&args.next().expect("dir"))).unwrap();
    let token: Token = serde_json::from_value(serde_json::json!({
        "access_token": "invalid", "refresh_token": "invalid", "user_id": "1",
        "session_id": "1", "expires_in": 3600, "obtained_at": gog_core::util::now()
    }))
    .unwrap();
    let comet = gog_run::comet::start(program.as_ref(), &token, "tester", &paths).await.unwrap();
    let open = std::net::TcpStream::connect(("127.0.0.1", 9977)).is_ok();
    println!("listening: {open}");
    comet.stop().await;
    let open = std::net::TcpStream::connect(("127.0.0.1", 9977)).is_ok();
    println!("listening after stop: {open}");
}
