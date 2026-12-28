use anyhow::{anyhow, Result};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tinybridge_core::{config::TinyBridgeConfig, Resources};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::time::{sleep, Duration, Instant};
use uuid::Uuid;

struct VmhostProcess {
    env_id: String,
    socket_path: PathBuf,
    child: Child,
    started: Instant,
}

impl VmhostProcess {
    /// End the process (if it hasn't already exited), reap it, and remove its socket and
    /// PID file so a later process that happens to get the same PID can't be mistaken for it.
    async fn end(&mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            self.child.kill().await?;
        }
        let _ = std::fs::remove_file(&self.socket_path);
        let _ = std::fs::remove_file(format!("{}.pid", self.socket_path.display()));
        Ok(())
    }
}

/// How a VM came to a stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// The guest powered itself off (or wasn't running).
    Clean,
    /// The guest didn't shut down in time, so its power has to be cut.
    Forced,
}

/// How long a guest gets to shut down before its power is cut. Clients wait up to 30s
/// for a reply, so this has to stay comfortably below that.
pub const STOP_GRACE: Duration = Duration::from_secs(20);

/// Ubuntu holds on to a power-button press until about 36s after boot, so a VM stopped
/// soon after it started needs to reach this age before its power may be cut.
/// A client may give up waiting for the reply by then; the stop still completes.
const MIN_AGE_BEFORE_POWER_OFF: Duration = Duration::from_secs(45);

/// `grace`, extended for a VM that only just started. Zero stays zero: that means "now".
fn grace_for_age(grace: Duration, age: Duration, min_age: Duration) -> Duration {
    if grace.is_zero() {
        grace
    } else {
        grace.max(min_age.saturating_sub(age))
    }
}

/// Ask the guest behind `socket_path` to power off and wait up to `grace` for it.
async fn shut_down_guest(socket_path: &Path, grace: Duration) -> StopOutcome {
    if grace.is_zero() {
        return StopOutcome::Forced;
    }
    let ask_and_wait = async {
        if is_stopped(&send_rpc(socket_path, "vmhost.status", json!({})).await?) {
            return Ok(());
        }
        // The request is a virtual power-button press, which is lost if the guest is still
        // booting and not listening yet, so repeat it. A guest that is already shutting
        // down ignores the extra ones.
        loop {
            check_rpc_error(&send_rpc(socket_path, "vmhost.stop", json!({})).await?)?;
            for _ in 0..10 {
                sleep(Duration::from_millis(200)).await;
                if is_stopped(&send_rpc(socket_path, "vmhost.status", json!({})).await?) {
                    return Ok::<(), anyhow::Error>(());
                }
            }
        }
    };
    match tokio::time::timeout(grace, ask_and_wait).await {
        Ok(Ok(())) => StopOutcome::Clean,
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "Could not shut the guest down cleanly");
            StopOutcome::Forced
        }
        Err(_) => StopOutcome::Forced,
    }
}

/// States in which there is no running guest left to shut down.
fn is_stopped(status: &serde_json::Value) -> bool {
    matches!(
        status["result"]["state"].as_str(),
        Some("Stopped" | "Error" | "unavailable")
    )
}

/// If a VM host from a previous daemon (one that crashed or was killed) is still serving
/// `socket_path`, shut it down. Otherwise the new host would refuse to start, and this
/// daemon would end up talking to the old one.
async fn stop_leftover(socket_path: &Path, grace: Duration) -> Result<()> {
    let Ok(stream) = UnixStream::connect(socket_path).await else {
        return Ok(());
    };
    // Ask the kernel who is listening instead of trusting the PID file.
    let pid = stream.peer_cred()?.pid().ok_or_else(|| {
        anyhow!(
            "could not identify the process using {}",
            socket_path.display()
        )
    })?;
    drop(stream);

    tracing::warn!(
        pid,
        "Found a VM left running by a previous daemon; shutting it down"
    );
    shut_down_guest(socket_path, grace).await;

    // SAFETY: plain signal to a process verified above to own this socket.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    for _ in 0..50 {
        if UnixStream::connect(socket_path).await.is_err() {
            let _ = std::fs::remove_file(socket_path);
            let _ = std::fs::remove_file(format!("{}.pid", socket_path.display()));
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err(anyhow!(
        "a VM from a previous daemon (pid {pid}) is still running and could not be stopped"
    ))
}

/// Boot assets for a new VM. `kernel_path`/`disk_path` are required; `initrd_path`/
/// `seed_image_path` are optional (a raw cloud image with neither still boots, just
/// with no datasource-provided login - see README's "The actual fix").
pub struct VmBootAssets {
    pub kernel_path: String,
    pub disk_path: String,
    pub initrd_path: Option<String>,
    pub seed_image_path: Option<String>,
    /// Receives the guest's console output.
    pub console_log_path: String,
}

pub struct VmManager {
    vmhosts: HashMap<Uuid, VmhostProcess>,
    vmhost_program: PathBuf,
    /// Holds the per-VM control sockets.
    sockets_dir: PathBuf,
    min_age: Duration,
}

impl VmManager {
    pub fn new() -> Self {
        VmManager {
            vmhosts: HashMap::new(),
            vmhost_program: PathBuf::from("tinybridge-vmhost"),
            sockets_dir: TinyBridgeConfig::default().vmhosts_dir(),
            min_age: MIN_AGE_BEFORE_POWER_OFF,
        }
    }

    #[cfg(test)]
    pub fn for_test(vmhost_program: PathBuf, sockets_dir: PathBuf) -> Self {
        VmManager {
            vmhosts: HashMap::new(),
            vmhost_program,
            sockets_dir,
            min_age: Duration::ZERO,
        }
    }

    pub async fn create_vm(
        &mut self,
        id: Uuid,
        name: String,
        boot_assets: VmBootAssets,
        resources: Resources,
    ) -> Result<()> {
        let VmBootAssets {
            kernel_path,
            disk_path,
            initrd_path,
            seed_image_path,
            console_log_path,
        } = boot_assets;
        let env_id = name.clone();
        // Must match TinyBridgeConfig::vmhost_socket_path, which the vmhost itself uses.
        let socket_path = self.sockets_dir.join(format!("{env_id}.sock"));
        std::fs::create_dir_all(&self.sockets_dir)?;
        stop_leftover(&socket_path, MIN_AGE_BEFORE_POWER_OFF).await?;

        // Spawn tinybridge-vmhost child process. This process is the one that actually owns
        // the real tinybridge_vz::VirtualMachine (see crates/tinybridge-vmhost) - it must be
        // codesigned with the com.apple.security.virtualization entitlement
        // (crates/tinybridge-vmhost/tinybridge-vmhost.entitlements) or every VM lifecycle
        // call below will fail with a real, honestly-surfaced FFI error.
        let mut command = tokio::process::Command::new(&self.vmhost_program);
        command
            .env("TINYBRIDGE_ENV_ID", &env_id)
            .env("TINYBRIDGE_KERNEL_PATH", &kernel_path)
            .env("TINYBRIDGE_DISK_PATH", &disk_path)
            .env("TINYBRIDGE_CPU_COUNT", resources.cpu.to_string())
            .env(
                "TINYBRIDGE_MEMORY_BYTES",
                resources.memory_bytes.to_string(),
            )
            .env("TINYBRIDGE_DISK_BYTES", resources.disk_bytes.to_string())
            .env("TINYBRIDGE_SERIAL_LOG_PATH", &console_log_path)
            .env("TINYBRIDGE_DISPLAY_WIDTH", "1920")
            .env("TINYBRIDGE_DISPLAY_HEIGHT", "1080")
            // Its own process group, so Ctrl-C in the daemon's terminal reaches only the
            // daemon, which then shuts guests down properly.
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // Both optional: a raw cloud image with neither still boots to a kernel prompt,
        // just with no VirtIO-blk root filesystem separate from the disk and no
        // datasource-provided login (see README's "The actual fix").
        if let Some(initrd_path) = &initrd_path {
            command.env("TINYBRIDGE_INITRD_PATH", initrd_path);
        }
        if let Some(seed_image_path) = &seed_image_path {
            command.env("TINYBRIDGE_SEED_IMAGE_PATH", seed_image_path);
        }

        let child = command
            .spawn()
            .map_err(|e| anyhow!("failed to spawn tinybridge-vmhost: {e}"))?;

        self.vmhosts.insert(
            id,
            VmhostProcess {
                env_id: env_id.clone(),
                socket_path,
                child,
                started: Instant::now(),
            },
        );

        Ok(())
    }

    /// Wait for the vmhost's control socket to appear, then issue a real `vmhost.start`
    /// RPC. Any error returned by the vmhost (including a real Virtualization.framework
    /// failure surfaced through tinybridge-vmhost's VmController) propagates here instead
    /// of being silently ignored.
    pub async fn start_vm(&self, id: Uuid) -> Result<()> {
        let vmhost = self
            .vmhosts
            .get(&id)
            .ok_or_else(|| anyhow!("VM host process not found"))?;

        self.wait_for_socket(&vmhost.socket_path).await?;

        let response = send_rpc(&vmhost.socket_path, "vmhost.start", json!({})).await?;
        check_rpc_error(&response)
    }

    /// Shut a VM down and end its host process. The guest is asked to power itself off
    /// and gets `grace` to do it; after that, or if it can't be asked, the power is cut.
    /// Either way nothing is left running when this returns `Ok`.
    pub async fn stop_vm(&mut self, id: Uuid, grace: Duration) -> Result<StopOutcome> {
        let Some(vmhost) = self.vmhosts.get_mut(&id) else {
            return Ok(StopOutcome::Clean); // nothing running
        };
        let grace = grace_for_age(grace, vmhost.started.elapsed(), self.min_age);
        let outcome = shut_down_guest(&vmhost.socket_path, grace).await;
        vmhost.end().await?;
        self.vmhosts.remove(&id);
        Ok(outcome)
    }

    /// Cut the VM's power by ending its host process.
    pub async fn force_stop_vm(&mut self, id: Uuid) -> Result<()> {
        if let Some(vmhost) = self.vmhosts.get_mut(&id) {
            vmhost.end().await?;
            self.vmhosts.remove(&id);
        }
        Ok(())
    }

    /// Stop every VM at the same time, for daemon shutdown.
    pub async fn stop_all(&mut self, grace: Duration) {
        let min_age = self.min_age;
        futures::future::join_all(self.vmhosts.values_mut().map(|vmhost| async move {
            let grace = grace_for_age(grace, vmhost.started.elapsed(), min_age);
            let outcome = shut_down_guest(&vmhost.socket_path, grace).await;
            if outcome == StopOutcome::Forced {
                tracing::warn!(env = %vmhost.env_id, "Guest did not shut down in time; powering it off");
            }
            if let Err(e) = vmhost.end().await {
                tracing::error!(env = %vmhost.env_id, error = %e, "Could not end VM host process");
            }
        }))
        .await;
        self.vmhosts.clear();
    }

    /// Cut the power on every VM at the same time.
    pub async fn force_stop_all(&mut self) {
        self.stop_all(Duration::ZERO).await;
    }

    /// Real, live VM status (state/ip/resource usage) as reported by tinybridge-vmhost,
    /// which in turn reads it straight from Virtualization.framework. Callers (e.g.
    /// `manager.rs::up()`) should use this instead of fabricating a status/IP.
    pub async fn status_vm(&self, id: Uuid) -> Result<serde_json::Value> {
        let vmhost = self
            .vmhosts
            .get(&id)
            .ok_or_else(|| anyhow!("VM host process not found"))?;

        let response = send_rpc(&vmhost.socket_path, "vmhost.status", json!({})).await?;
        check_rpc_error(&response)?;
        response
            .get("result")
            .cloned()
            .ok_or_else(|| anyhow!("vmhost.status response missing 'result' field"))
    }

    async fn wait_for_socket(&self, socket_path: &PathBuf) -> Result<()> {
        const MAX_ATTEMPTS: u32 = 50; // 50 * 100ms = 5s
        for attempt in 0..MAX_ATTEMPTS {
            if UnixStream::connect(socket_path).await.is_ok() {
                return Ok(());
            }
            if attempt + 1 == MAX_ATTEMPTS {
                return Err(anyhow!(
                    "tinybridge-vmhost did not open its control socket at {} within {}ms",
                    socket_path.display(),
                    MAX_ATTEMPTS * 100
                ));
            }
            sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }
}

fn check_rpc_error(response: &serde_json::Value) -> Result<()> {
    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown vmhost error");
        return Err(anyhow!("vmhost RPC error: {message}"));
    }
    Ok(())
}

async fn send_rpc(
    socket_path: &Path,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let mut stream = UnixStream::connect(socket_path).await?;
    let request = json!({"jsonrpc": "2.0", "method": method, "params": params, "id": 1});
    stream.write_all(request.to_string().as_bytes()).await?;
    stream.write_all(b"\n").await?;

    let (reader, _) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();
    if let Some(line) = lines.next_line().await? {
        let response: serde_json::Value = serde_json::from_str(&line)?;
        Ok(response)
    } else {
        Err(anyhow!("No response from vmhost"))
    }
}

impl Default for VmManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_freshly_started_vm_gets_extra_time() {
        let secs = Duration::from_secs;
        assert_eq!(grace_for_age(secs(20), secs(5), secs(45)), secs(40));
        assert_eq!(grace_for_age(secs(20), secs(30), secs(45)), secs(20));
        assert_eq!(grace_for_age(secs(20), secs(3600), secs(45)), secs(20));
        assert_eq!(grace_for_age(secs(0), secs(5), secs(45)), secs(0));
    }
}
