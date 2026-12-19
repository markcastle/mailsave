//! `mailsave folders <account> [--inventory]`: the folder list, read-only.
//!
//! One call on the engine's connection use cases. With `--inventory`,
//! Ctrl-C asks the engine to stop after the folder it is counting; a second
//! Ctrl-C stops at once, which is safe because nothing is ever written to
//! the server.

use mailsave_core::connection::{CancelFlag, ConnectionError, FailureReport, InventoryOptions};

use crate::World;
use crate::accounts::{exit_for, failure_text, resolve};
use crate::app::Storage;
use crate::cli::FoldersArgs;
use crate::exit::Exit;
use crate::output::Reply;
use crate::render;

/// Raises `cancel` on the first Ctrl-C and returns on the second.
async fn stop_requests(cancel: CancelFlag) {
    if tokio::signal::ctrl_c().await.is_err() {
        // No way to listen for Ctrl-C here: never ask for a stop.
        std::future::pending::<()>().await;
    }
    cancel.cancel();
    eprintln!("Stopping after the folder being counted. Press Ctrl-C again to stop now.");
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// `mailsave folders`.
pub fn run(world: &World<'_>, storage: &Storage, args: &FoldersArgs) -> Reply {
    let account = match resolve(world, storage, &args.connect.account) {
        Ok(account) => account,
        Err(reply) => return reply,
    };
    let listed = storage.with_connections(world, args.connect.password_stdin, async |service| {
        if !args.inventory {
            return Some(service.list_folders(account.id()).await);
        }
        let cancel = CancelFlag::new();
        tokio::select! {
            report = service.inventory(account.id(), InventoryOptions::default(), &cancel) => Some(report),
            () = stop_requests(cancel.clone()) => None,
        }
    });
    let report = match listed {
        Ok(Some(Ok(report))) => report,
        Ok(Some(Err(ConnectionError::Failed(failure)))) => {
            let failure = FailureReport::from(&failure);
            return Reply::new(
                exit_for(&failure),
                format!("The folders could not be listed.\n{}", failure_text(&failure)),
            )
            .with("failure", &failure);
        }
        Ok(Some(Err(ConnectionError::Account(error)))) => return Reply::failed(format!("{error}.")),
        Ok(None) => return Reply::needs_attention("Stopped at your request. Nothing was changed on the server."),
        Err(message) => return Reply::failed(message),
    };
    let exit = if report.complete { Exit::Success } else { Exit::Warnings };
    Reply::new(exit, render::folders(&report)).with("report", &report)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::signal::unix::{SignalKind, signal};

    fn interrupt_this_process() {
        let status = std::process::Command::new("kill")
            .args(["-INT", &std::process::id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn the_first_ctrl_c_asks_for_a_stop_and_the_second_ends_the_wait() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // Registered before any signal is sent, so that the signal can
            // never reach a process without a handler and end the tests.
            let _registered = signal(SignalKind::interrupt()).unwrap();
            let cancel = CancelFlag::new();
            let waiting = tokio::spawn(stop_requests(cancel.clone()));
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(!cancel.is_cancelled());

            interrupt_this_process();
            for _ in 0..200 {
                if cancel.is_cancelled() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(cancel.is_cancelled(), "the first Ctrl-C asks the inventory to stop");
            assert!(!waiting.is_finished(), "one Ctrl-C does not end the work at once");

            interrupt_this_process();
            tokio::time::timeout(Duration::from_secs(5), waiting)
                .await
                .expect("the second Ctrl-C ends the wait")
                .unwrap();
        });
    }
}
