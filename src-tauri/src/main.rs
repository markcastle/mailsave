//! The `mailsave-app` binary. Everything lives in the library so that tests
//! can reach it; this file only starts it.

// No console window behind the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    mailsave_app::run();
}
