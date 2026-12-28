//! Runs the real `tinybridged` binary in a throwaway home folder, with a stand-in for the
//! VM host, and checks what happens when it is told to stop.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Daemon {
    process: Child,
    home: tempfile::TempDir,
    data: PathBuf,
}

impl Daemon {
    fn start() -> Self {
        // Not the default temp folder: its path plus ours exceeds macOS's 103-byte
        // limit for socket paths.
        let home = tempfile::tempdir_in("/tmp").unwrap();
        let data = home.path().join(if cfg!(target_os = "macos") {
            "Library/Application Support/TinyBridge"
        } else {
            ".local/share/TinyBridge"
        });
        let bin = home.path().join("bin");
        for dir in [&bin, &data.join("assets"), &data.join("vmhost")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(data.join("assets/kernel"), "kernel").unwrap();
        std::fs::write(data.join("assets/disk.raw"), "disk").unwrap();

        let vmhost = bin.join("tinybridge-vmhost");
        let script = format!(
            "#!/bin/sh\nFAKE_VMHOST_DIR='{}' exec python3 -I '{}/tests/fake-vmhost.py'\n",
            data.join("vmhost").display(),
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::write(&vmhost, script).unwrap();
        std::fs::set_permissions(&vmhost, std::fs::Permissions::from_mode(0o755)).unwrap();

        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let process = Command::new(env!("CARGO_BIN_EXE_tinybridged"))
            .arg("--socket")
            .arg(home.path().join("d.sock"))
            .env("HOME", home.path())
            .env_remove("XDG_DATA_HOME")
            .env("PATH", path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let daemon = Daemon {
            process,
            home,
            data,
        };
        wait_until("the daemon to listen", || {
            UnixStream::connect(daemon.socket()).is_ok()
        });
        daemon
    }

    fn socket(&self) -> PathBuf {
        self.home.path().join("d.sock")
    }

    fn up(&self, name: &str) {
        let mut stream = UnixStream::connect(self.socket()).unwrap();
        writeln!(
            stream,
            r#"{{"jsonrpc":"2.0","id":1,"method":"environment.up","params":{{"name":"{name}"}}}}"#
        )
        .unwrap();
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply).unwrap();
        assert!(reply.contains("\"running\""), "{reply}");
    }

    fn signal(&self, signal: i32) {
        assert_eq!(unsafe { libc::kill(self.process.id() as i32, signal) }, 0);
    }

    fn events(&self) -> String {
        std::fs::read_to_string(self.data.join("vmhost/events.log")).unwrap_or_default()
    }

    fn assert_exits_cleanly(&mut self) {
        let mut status = None;
        wait_until("the daemon to exit", || {
            status = self.process.try_wait().unwrap();
            status.is_some()
        });
        assert!(status.unwrap().success(), "{status:?}");
        assert!(!self.socket().exists());
        for line in self.events().lines() {
            let pid: i32 = line.split(' ').next().unwrap().parse().unwrap();
            assert_ne!(
                unsafe { libc::kill(pid, 0) },
                0,
                "VM host {pid} is still running"
            );
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn sigterm_stops_an_idle_daemon() {
    let mut daemon = Daemon::start();
    daemon.signal(libc::SIGTERM);
    daemon.assert_exits_cleanly();
}

#[test]
fn ctrl_c_shuts_guests_down_before_exiting() {
    let mut daemon = Daemon::start();
    daemon.up("a");
    daemon.up("b");
    daemon.signal(libc::SIGINT);
    daemon.assert_exits_cleanly();
    assert_eq!(daemon.events().matches("powered-off").count(), 2);
}

#[test]
fn a_second_signal_does_not_wait_for_a_stuck_guest() {
    let mut daemon = Daemon::start();
    daemon.up("ignores-stop");
    let start = Instant::now();
    daemon.signal(libc::SIGINT);
    wait_until("the guest to be asked", || {
        daemon.events().contains("stop-requested")
    });
    daemon.signal(libc::SIGINT);
    daemon.assert_exits_cleanly();
    assert!(
        start.elapsed() < Duration::from_secs(14),
        "waited for the full grace period"
    );
}
