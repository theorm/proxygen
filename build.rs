use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=GIT_HASH");
    println!("cargo:rerun-if-changed=.git/HEAD");

    let git_hash = std::env::var("GIT_HASH")
        .ok()
        .or_else(short_git_hash)
        .unwrap_or_else(|| "unknown".to_owned());
    let git_hash = git_hash.chars().take(7).collect::<String>();

    println!("cargo:rustc-env=GIT_HASH={git_hash}");
}

fn short_git_hash() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .output()
        .ok()?;
    if output.status.success() {
        String::from_utf8(output.stdout)
            .ok()
            .map(|hash| hash.trim().to_owned())
            .filter(|hash| !hash.is_empty())
    } else {
        None
    }
}
