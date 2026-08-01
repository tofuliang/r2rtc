#![doc = "Build-time version metadata for the r2rtc binary."]

use std::env;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=R2RTC_COMMIT_ID");
    emit_git_rerun_paths();
    let commit_id = env::var("R2RTC_COMMIT_ID")
        .ok()
        .and_then(|value| normalize_commit_id(&value))
        .or_else(git_commit_id)
        .unwrap_or_else(|| String::from("unknown"));
    println!("cargo:rustc-env=R2RTC_COMMIT_ID={commit_id}");
}

fn git_commit_id() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let commit_id = String::from_utf8(output.stdout).ok()?;
    normalize_commit_id(&commit_id)
}

fn normalize_commit_id(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

fn emit_git_rerun_paths() {
    println!("cargo:rerun-if-changed=.git/HEAD");
    let Ok(head) = std::fs::read_to_string(".git/HEAD") else {
        return;
    };
    let Some(reference) = head.trim().strip_prefix("ref: ") else {
        return;
    };
    println!("cargo:rerun-if-changed=.git/{reference}");
}
