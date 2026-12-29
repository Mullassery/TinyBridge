use anyhow::Result;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tinybridge_core::pid_lock::PidLock;
use tinybridge_dds::DdsManager;
use tokio::sync::Mutex;

use crate::graceful_shutdown::ShutdownCoordinator;
use crate::manager::EnvironmentManager;
use crate::server;

/// How long guests get to shut down when the daemon exits. launchd kills a service about
/// 20s after asking it to stop, so this has to be shorter.
/// A VM that has only just booted gets longer; see `MIN_AGE_BEFORE_POWER_OFF`.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(15);

/// Serve requests until a shutdown is requested, then stop all VMs and return.
pub async fn run(socket_path: PathBuf, shutdown: ShutdownCoordinator) -> Result<()> {
    // Create parent directories if needed
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Only removes the existing socket (if any) once it's confirmed to be
    // orphaned -- i.e. left behind by a process that's no longer running,
    // not a still-live instance. See pid_lock.rs. The lock is held for the
    // rest of this function's lifetime (it's dropped, cleaning up the PID
    // file, when `run` returns).
    let _pid_lock = PidLock::acquire(&socket_path)?;

    let listener = UnixListener::bind(&socket_path)?;
    listener.set_nonblocking(true)?;

    // Harden the daemon's control socket to owner-only access rather than relying on the
    // process umask (see SECURITY.md - VM Control Socket). Any peer able to connect can
    // drive full environment lifecycle operations.
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
    }

    tracing::info!("Listening on {:?}", socket_path);

    let manager = EnvironmentManager::new();
    manager.repair_ssh_config();
    let manager = Arc::new(Mutex::new(manager));
    let dds_manager = Arc::new(parking_lot::Mutex::new(DdsManager::new()));
    let listener = tokio::net::UnixListener::from_std(listener)?;

    let mut signals = shutdown.subscribe();
    // A signal that arrived before `subscribe` is only visible through the flag.
    while !shutdown.is_shutting_down() {
        tokio::select! {
            _ = signals.recv() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let manager = Arc::clone(&manager);
                    let dds_manager = Arc::clone(&dds_manager);
                    tokio::spawn(async move {
                        if let Err(e) = server::handle_connection(stream, manager, dds_manager).await {
                            tracing::error!("Connection error: {}", e);
                        }
                    });
                }
                Err(e) => tracing::error!("Accept error: {}", e),
            },
        }
    }

    tracing::info!("Shutting down; stopping VMs (signal again to power them off now)");
    drop(listener);
    // Only signals from here on count as a second one.
    let mut signals = shutdown.subscribe();
    // Holding the lock until exit also keeps open connections from starting a new VM.
    // A second signal has to work even while another request holds it, hence the select.
    let mut manager = tokio::select! {
        manager = manager.lock() => manager,
        _ = signals.recv() => {
            tracing::warn!("Second signal received; waiting for the current operation, then powering off");
            let mut manager = manager.lock().await;
            manager.force_stop_all().await;
            manager
        }
    };
    let interrupted = tokio::select! {
        _ = manager.stop_all(SHUTDOWN_GRACE) => false,
        _ = signals.recv() => true,
    };
    if interrupted {
        tracing::warn!("Second signal received; powering off VMs");
        manager.force_stop_all().await;
    }

    let _ = std::fs::remove_file(&socket_path);
    tracing::info!("Daemon stopped");
    Ok(())
}
