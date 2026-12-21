//! Build script for the desktop shell.
//!
//! Two jobs. It records the short git commit so the About section can say
//! exactly which code is running. And it tells Tauri the full list of the
//! app's own commands, so each one gets a permission and the window may call
//! only the commands its capability file grants (spec section 12).

/// Every command the shell registers. Keep in step with `lib.rs` and with
/// `capabilities/default.json`; a command missing here cannot be called.
const COMMANDS: &[&str] = &[
    "app_info",
    "get_settings",
    "update_settings",
    "check_update",
    "install_update",
    "open_release_notes",
    "list_security_profiles",
    "list_accounts",
    "save_account",
    "set_account_password",
    "remove_account",
    "test_account",
    "list_folders",
    "cancel_inventory",
    "inspect_certificate",
    "pin_certificate",
    "diagnose_account",
    "plan_backup",
    "start_backup",
    "resume_job",
    "pause_job",
    "cancel_job",
    "stop_job_now",
    "list_jobs",
    "get_job",
    "get_report",
    "export_report",
    "choose_folder",
    "list_archives",
    "inspect_archive",
    "verify_archive",
    "plan_restore",
    "start_restore",
    "get_restore_report",
    "plan_migration",
    "run_migration",
];

fn main() {
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|commit| !commit.is_empty())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=MAILSAVE_COMMIT={commit}");
    println!("cargo:rerun-if-changed=../.git/HEAD");
    println!("cargo:rerun-if-changed=../.git/refs/heads");

    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    let attributes = tauri_build::Attributes::new().app_manifest(manifest);
    if let Err(error) = tauri_build::try_build(attributes) {
        // A build script reports failure by exiting non-zero with a message.
        eprintln!("tauri build step failed: {error:#}");
        std::process::exit(1);
    }
}
