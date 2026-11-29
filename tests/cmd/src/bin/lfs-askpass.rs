//! Rust port of upstream's `t/cmd/lfs-askpass.go`, an askpass program for
//! `GIT_ASKPASS`, `SSH_ASKPASS`, and `core.askPass`.
//!
//! It answers a prompt containing `Username` with `LFS_ASKPASS_USERNAME`,
//! or `user` if that's unset, and one containing `Password` with
//! `LFS_ASKPASS_PASSWORD`, or `pass`. Any other prompt gets an empty line.

fn main() {
    let prompt = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let answer = if prompt.contains("Username") {
        std::env::var("LFS_ASKPASS_USERNAME").unwrap_or_else(|_| "user".into())
    } else if prompt.contains("Password") {
        std::env::var("LFS_ASKPASS_PASSWORD").unwrap_or_else(|_| "pass".into())
    } else {
        String::new()
    };
    println!("{answer}");
}
