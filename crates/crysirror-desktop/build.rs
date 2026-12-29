//! Names the macOS player. The menu bar shows the executable's file name
//! unless the program carries an `Info.plist`; outside an app bundle that is a
//! section of the executable.
//!
//! The About panel also shows the commit the player was built from.
use std::{path::Path, process::Command};

/// Trimmed output of git in this folder; nothing outside a checkout.
fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

fn main() {
    let commit = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    println!("cargo::rustc-env=CRYSIRROR_COMMIT={commit}");
    // The log of HEAD grows with every commit, checkout and reset.
    for name in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", name]).filter(|path| Path::new(path).exists()) {
            println!("cargo::rerun-if-changed={path}");
        }
    }
    println!("cargo::rerun-if-changed=macos/Info.plist");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets the manifest folder");
        for arg in ["-sectcreate", "__TEXT", "__info_plist", &format!("{dir}/macos/Info.plist")] {
            println!("cargo::rustc-link-arg-bins=-Xlinker");
            println!("cargo::rustc-link-arg-bins={arg}");
        }
    }
}
