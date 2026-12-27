# Honest Roadmap & Technical Debt

This file tracks what actually works, what's dead/orphaned, and what's real technical debt,
verified directly against the code and CI as of this pass (2026-09-21). It follows this
project's non-negotiable honesty rule: no "planned"/"may be added" hedging for things that
are simply broken, unwired, or don't exist — those are named as such. For day-to-day status
(platform support, install path, "what's actually been verified") see the root
[README.md](../../README.md) — it is kept more current than this file for that. This file exists
for the things README doesn't already cover in depth: dead code, dependency debt, and a
concrete follow-up punch list.

## 1. Works and verified

- **macOS Virtualization.framework VM lifecycle** (start/stop/status over Unix-socket
  JSON-RPC, per-VM `tinybridge-vmhost` process) — see README's "What's actually been
  verified" section. Verified by direct observation, not just by tests passing.
- **Guest boot to a real login prompt** with cloud-init credentials — verified 2026-08-28,
  see README.
- **`tinybridge launch`'s real code path (`EnvironmentManager::up()`) now drives a real VM
  to `Running`** — fixed and live-verified 2026-09-27 (see README's "vs Lima" section). Was
  previously guaranteed to fail on a fresh install (`create_vm` called with a hardcoded
  `vmlinux`/`rootfs.img` pair that never existed, and no way to pass the `initrd`/seed-image
  config the only proven-working boot path actually needs). Now wired end-to-end and
  covered by a real, `#[ignore]`-gated regression test that spawns an actual codesigned
  `tinybridge-vmhost` against real assets
  (`tinybridge-daemon/src/manager.rs::tests::up_drives_a_real_vm_to_running_state_via_the_daemon_code_path`).
  Also fixed in the same pass: the SSH config entry `up()` generates hardcoded
  `"192.168.105.2"` unconditionally instead of using the real resolved guest IP — silently
  wrong whenever they differed. No automated asset-acquisition pipeline exists yet; see
  README for the still-manual steps.
- **Build/lint/test gates**, re-verified directly during this pass:
  - `swift build --package-path swift/ -c release` — succeeds.
  - `cargo build --workspace` — succeeds (one pre-existing, documented warning: `block
    v0.1.6` future-incompatibility, see §3).
  - `cargo fmt --check` — clean.
  - `cargo clippy --workspace --all-targets -- -D warnings` — clean, 0 warnings.
  - `cargo test --workspace --exclude tinybridge-daemon` (with `DYLD_LIBRARY_PATH` set to
    an **absolute** path — a relative path silently fails to load the dylib for `cargo
    test`, though not for `build`/`clippy`) — **408 passed, 0 failed**.
  - `cargo test -p tinybridge-daemon` — **194 passed, 0 failed**. (README previously said
    185/194 with 9 pre-existing skipped failures; that's now stale — verified directly here
    that all 194 pass and CI no longer excludes any of them. README has been corrected in
    this pass.)
- **DDS networking CLI** (`tinybridge dds`) — real, wired end-to-end:
  `crates/tinybridge-cli/src/commands/dds.rs` → `crates/tinybridge-daemon/src/dds_rpc.rs` /
  `daemon.rs`.
- **Clipboard bridge** (`crates/tinybridge-clipboard`) — wired into the daemon
  (`crates/tinybridge-daemon/src/clipboard_sync.rs`), but depends on host→guest
  connectivity, which is currently blocked (see README's "Remaining known gap") — so treat
  this as wired-but-currently-inoperable rather than end-to-end verified.

## 2. Partially works / disclosed gaps (already covered in README, cross-referenced here)

- Windows/Linux hypervisor backends: unimplemented scaffolding (README, "Honest status").
- **FIXED (2026-10-04): VirtioFS host-directory sharing is now wired to the real FFI.**
  The fundamental constraint (Virtualization.framework has no API to hot-add a share to an
  already-created VM -- `VZVirtioFileSystemDeviceConfiguration`/`VZSharedDirectory` must be
  set on `VZVirtualMachineConfiguration.directorySharingDevices` *before*
  `VZVirtualMachine` is constructed) meant `VirtioFS::attach(&self, vm: &VirtualMachine)`
  could never work no matter how it was implemented -- it still returns a real,
  honest error. The real fix moves share configuration to VM-creation time instead:
  `TBVMConfig` (C ABI) gained `virtiofs_shares`/`virtiofs_share_count`; `TinyBridgeVZ.swift`'s
  `tb_vm_create` now builds real `VZSharedDirectory` + `VZVirtioFileSystemDeviceConfiguration`
  objects from them before calling `vmConfig.validate()`; `VmConfig` (Rust) gained
  `with_virtiofs_share(spec)`; `VirtioFS::into_spec(allowed_roots)` validates scope (same
  `validate_scope` logic as before, unchanged) and produces the spec. Verified with a real
  ad-hoc-codesigned test binary (the `com.apple.security.virtualization` entitlement
  `tinybridge-vmhost` already has, which a plain `cargo test` binary doesn't): a real VM
  config with a real, validly-scoped VirtioFS share passes
  `VZVirtualMachineConfiguration.validate()` and `VZVirtualMachine(configuration:)`
  construction. The committed regression test
  (`tinybridge-vz::vm::tests::test_vm_create_with_real_virtiofs_share_succeeds`) gracefully
  skips under the unsigned `cargo test` binary CI normally runs (can't create any VM at
  all without the entitlement, so there's nothing to assert) rather than requiring ad-hoc
  signing as part of the test suite -- see the commit for the manual verification
  transcript.
- Host→guest SSH/TCP: blocked on a one-time macOS "Local Network" permission grant, not a
  code bug (README, "Remaining known gap").
- Homebrew distribution: the tap is public; `tinybridge-vmhost` in the release tarball has no
  `LC_RPATH` (README, "Installing" / "Known debt", issues #1/#2).
- Two CLI `TODO`s (verified still present, unchanged from README's own count):
  `crates/tinybridge-cli/src/commands/logs.rs:46` and
  `crates/tinybridge-cli/src/commands/launch.rs:134`.

## 3. Documented-but-dead code and fabricated docs found and fixed in this pass

These were found by cross-checking every doc under `docs/` against `grep`-verified usage in
the actual crates. All of the docs below have been moved to `docs/archive/` (with specifics
in `docs/archive/README.md`) rather than left as if current:

- **`crates/tinybridge-macos/`** — **DELETED (2026-10-04).** Was a SwiftUI menu-bar app
  prototype (757-line `main.swift`, its own `Package.swift`), not a Cargo crate despite
  living under `crates/` (no `Cargo.toml`), not a workspace member, not built by CI, and
  talked to the daemon over a hardcoded TCP port 7890 while the real daemon speaks
  Unix-socket JSON-RPC — it could not have connected to the real daemon even if built.
  The nine docs that described this (or the `.dmg`/notarized-installer/Homebrew-cask
  distribution built around it) as if it were current or shipping were already archived in
  an earlier pass (see `docs/archive/README.md`). Resolving the "finish it or delete it"
  follow-up this section used to flag: finishing it for real would have meant a genuinely
  large rebuild (porting the client off TCP onto the real Unix-socket protocol, real
  workspace/CI/distribution integration) — deleted rather than carrying unbuilt,
  disconnected, misleadingly-placed code indefinitely. A real macOS menu-bar companion app
  remains a legitimate future feature; it would be a fresh build, not a resurrection of
  this prototype.
- **`crates/tinybridge-devices`** — a real, compiling workspace member (~1,300 lines,
  `cargo build --workspace` includes it) implementing hardware-passthrough policy. It is
  **never referenced by the daemon or CLI** (`grep -r tinybridge_devices crates/` outside
  its own directory returns nothing; there is no `tinybridge devices` command in
  `crates/tinybridge-cli/src/commands/`). Docs (`DEVICE_POLICY_GOVERNANCE.md`,
  `GRANULAR_DEVICE_MANAGEMENT.md`, now archived) claimed "Security Level: Enterprise-Grade"
  / "Compliance Ready: Yes" for this — false; it's dead code with no consumer.
- **`crates/tinybridge-daemon/src/ip_monitor.rs`** (465 lines) — `mod ip_monitor;` is
  declared in `main.rs:17`, but `IpMonitor::new()` is called **only from the module's own
  `#[cfg(test)]` block** (lines ~404, 422, 442, 456) — it is never instantiated by the
  running daemon and never wired to any RPC handler. `detect_network_path()` (line 292) and
  `record_security_event()` (line 302) are plain setters with no actual VPN/firewall
  detection or anomaly-detection algorithm behind them, despite `IP_MONITORING.md` (now
  archived) describing this as a "production-grade," "enterprise-grade" system with
  OpenTelemetry export and compliance/forensics use cases.
- **Fabricated compliance claim**: `docs/DDS_OPT_IN_DESIGN.md` (now archived) claimed
  "Compliance Ready — Satisfies SOC 2 / ISO 27001 / PCI-DSS." No compliance audit,
  certification, or SOC 2/ISO/PCI-DSS work has ever been done on this project. This was the
  single most serious fabrication found in the repo and must never be reintroduced.
- **Stale license/visibility claims**: `docs/CLAUDE.md` and `docs/PRODUCT_VISION.md` (both
  deleted, not archived — superseded by the root README and root `PRODUCT_VISION.md` with
  no additional historical value) stated `License: Proprietary` and `Repository: Private`,
  both false since the Apache-2.0 relicense and this repo going public.
- **~25 other dated planning/status docs** (`WEEK_*`, `SESSION_SUMMARY*`, `PHASE_*`,
  `IMPLEMENTATION_*`, `CRITICAL_GAPS_ANALYSIS.md`, `TESTING_REPORT.md`,
  `TINYBRIDGE_2_0_INTEGRATION_ROADMAP.md`, `COMPETITIVE_ANALYSIS_ORBSTACK.md`,
  `COMPETITIVE_POSITIONING.md`, etc.) were moved to `docs/archive/` as pre-honesty-pass
  planning artifacts, not individually fact-checked line by line — assume anything in them
  may be stale or aspirational.
- **`.github/INSTALL.md`** (deleted) — described `pip install tinybridge`, Python 3.10+
  requirements, and a `uv tool install` flow. This is a Rust/Swift project with no PyPI
  package at all; this file was boilerplate from an unrelated template, not edited for this
  project.
- **`.github/CI_ERRORS.md`** (deleted) — a generic template referencing a
  `../../CI_ERRORS_REPORT.md` file that does not exist in this repo and a `$REPO_NAME`
  placeholder never filled in.
- **`.github/workflows/test-dispatch.yml`** (deleted) — a workflow whose entire body was
  `echo "Workflow dispatch triggered"`; no functional purpose.

## 4. Real, unfixed technical debt (needs a dedicated follow-up session)

- **Vulnerable/unsound dependencies** (`cargo audit`, run directly during this pass):
  - `rsa 0.9.10` (pulled in transitively via the `ssh-key` dependency used by
    `tinybridge-ssh`) — **RUSTSEC-2023-0071**, "Marvin Attack" timing side-channel, medium
    severity (5.9). **No fixed version exists upstream** as of this pass; this can only be
    resolved by `ssh-key` (or its own dependency) shipping a fix, or by
    `tinybridge-ssh` dropping RSA key support / switching away from `ssh-key`. Not
    something this pass can safely fix.
  - `lru 0.12.5` (direct dependency of `tinybridge-router`, pinned via the workspace
    `Cargo.toml`) — **two active soundness advisories**: RUSTSEC-2026-0253 (use-after-free
    in `LruCache::pop()` under panic) and RUSTSEC-2026-0002 (`IterMut` violates Stacked
    Borrows). Latest available is `0.18.4` — a 6-minor-version jump likely to have breaking
    API changes in `tinybridge-router`; needs an actual upgrade-and-retest pass, not a blind
    version bump.
  - `number_prefix 0.4.0` (transitive, via `indicatif`) — flagged unmaintained
    (RUSTSEC-2025-0119). Low severity, no known vulnerability, just unmaintained.
  - A `security-audit` CI job (`cargo audit`) has been added in this pass
    (`.github/workflows/ci.yml`) but is **advisory-only** (`|| echo ...`, does not fail the
    build) specifically because of the `rsa` finding above having no available fix yet.
    Flip it to a hard failure once these are triaged/resolved or explicitly allow-listed via
    `cargo audit --ignore RUSTSEC-2023-0071` with a comment explaining why.
- **Blanket warning suppression hides dead code from the compiler**:
  `crates/tinybridge-daemon/src/main.rs:1` has
  `#![allow(unused_imports, unused_variables, unexpected_cfgs, dead_code)]` at the crate
  root. This is very likely *why* `ip_monitor.rs`'s dead code (see §3) was never caught by
  a compiler warning — `dead_code` lints are disabled for the entire binary. Recommend
  narrowing this to per-item `#[allow(dead_code)]` with a reason comment (as is already done
  correctly in a few other files, e.g. `crates/tinybridge-daemon/src/vz.rs:14`) so real dead
  code shows up again.
- **`crates/tinybridge-daemon/src/okf_updater.rs`** has 12 separate `#[allow(dead_code)]`
  annotations across a single file — a large fraction of its public surface is explicitly
  marked unused rather than removed or wired in. Worth an audit of whether "OKF" (OpenTelemetry
  Key Facts / quality-gate status calculation, per git history) is actually consumed anywhere
  or is itself another orphaned subsystem like `ip_monitor.rs`.
- **~250 `.unwrap()` calls** across `crates/*/src/*.rs` (rough count via grep, top-level
  files only, not recursive into submodules — the real number including submodules is
  higher). Not inherently wrong for a CLI tool, but worth an audit for the paths that handle
  untrusted input (guest disk images, RPC payloads, CLI args) vs. paths where a panic is an
  acceptable "this should never happen" invariant.
- **`homebrew-release/` directory has 9 stale binary release tarballs committed directly to
  git** (`tinybridge-0.3.0-*.tar.gz`, `tinybridge-vmhost-0.3.0-*.tar.gz`,
  `tinybridged-0.3.0-*.tar.gz`, and their `0.4.0` equivalents — ~9.7 MB), superseded by the
  current `v0.6.0`. This directly contradicts the project's own stated convention
  (`.gitignore`'s `/release/` entry: "Release build output ... uploaded to GitHub Releases,
  not committed"). Removing them now only stops the tree from growing further — the bytes
  are already in git history and would need a history rewrite (`git filter-repo`/BFG) to
  actually reclaim space, which is disruptive to any existing clones/forks and was not
  attempted in this pass. **Recommend**: stop committing new release tarballs here, remove
  the stale ones from the working tree in a dedicated follow-up, and decide separately
  whether a history rewrite is worth the disruption.
- **`docs/BUILD_ASSETS_GUIDE.md`'s Firecracker/cloud-hypervisor release URLs are 404**
  (already noted by README itself, re-surfaced here for visibility): the kernel URLs this
  doc references no longer resolve. README's own "actual fix" section documents the
  real, working alternative (extract kernel/initrd from the cloud image's own `/boot`), so
  this doc is stale relative to README, not just relative to upstream.
- **`.github/workflows/assets.yml`**: shellcheck (via `actionlint`) flags 3 `SC2086`
  (unquoted variable expansion) info-level issues around line 69 (`ls -lh assets/vmlinux*`
  style globs). Cosmetic, not a functional bug, left as-is; low priority.
- **`docs/CLIPBOARD.md` and `docs/SSH_EXPERIENCE.md`** (kept, not archived) both describe
  frictionless SSH/clipboard flows that depend on host→guest connectivity, which README
  documents as currently broken pending a manual macOS permission grant. Neither doc has
  been independently verified end-to-end in this pass; treat both as design references, not
  proof the described flow currently works.

## 5. Not built at all

- Any macOS GUI application that's part of the shipped product (the `tinybridge-macos`
  prototype in §3 is unbuilt, unwired scaffolding, not a shipped feature).
- ROS 2 DDS, "transparent CUDA routing," remote-GPU integration (RunPod etc.), and any
  compliance certification — all were described in archived docs as if real or imminent;
  none exist in the codebase in any form beyond the `tinybridge-dds` CLI plumbing described
  in §1 (which does real DDS *environment configuration*, not ROS 2-specific behavior).
- A tested, bundled guest kernel+rootfs pipeline (README, "Known debt").

## 6. Quick-fix pass (2026-09-22)

A follow-up pass targeting only safe, well-understood, low-risk fixes — no architectural
rewrites, no Windows/Linux backend implementation, no C ABI changes. One item found and fixed:

- ~~**Lock-poisoning panics in `crates/tinybridge-core`'s platform-adapter scaffolding.**~~
  **Fixed.** `macos_adapter.rs`, `windows_adapter.rs`, `linux_adapter.rs`, and
  `platform_registry.rs` (the dead/unwired scaffolding described in §2-3 above — none of this
  is reachable from the daemon, CLI, or any RPC path) all called `.read().unwrap()` /
  `.write().unwrap()` directly on their internal `RwLock`s. A panic by any caller while
  holding the lock (e.g. a future real adapter implementation hitting an unexpected FFI/OS
  error) would poison the lock and make every *subsequent* call panic too, permanently
  wedging that adapter (or, for `platform_registry.rs`, every registered adapter) behind a
  poisoned lock. Changed all 15 call sites to
  `.unwrap_or_else(|poisoned| poisoned.into_inner())`, which recovers the guard instead —
  safe here because none of these types' methods ever leave the underlying `HashMap` in a
  torn/partially-written state (each mutation is a single atomic insert/remove). Added
  `test_survives_poisoned_lock` to all four files (spawns a thread that panics while holding
  the lock, joins it, then asserts the adapter/registry is still fully usable) — each test
  fails with a `PoisonError` panic against the pre-fix code and passes after. Left untouched:
  the fact that these modules are dead scaffolding at all (that's the pre-existing, disclosed
  §2/§3 gap — implementing a real Windows/Linux backend is explicitly out of scope for this
  pass) and the real (`tokio::sync::Mutex`-based, non-poisoning) locking in
  `crates/tinybridge-vmhost`, which was already correct and needed no change.
- Everything else in §4 (`rsa`/`lru` advisories, blanket `dead_code` allow in
  `tinybridge-daemon/src/main.rs`, `okf_updater.rs`'s 12 `#[allow(dead_code)]`s, the ~250
  `.unwrap()` count, the committed release tarballs, the Firecracker URL 404s) and the two CLI
  `TODO`s in §2 were reviewed and deliberately left alone: each either needs a real upgrade-
  and-retest pass, a wiring/audit decision, or is already correctly scoped as a dedicated
  follow-up rather than a quick fix. `cargo fmt --check`, `cargo clippy --workspace
  --all-targets -- -D warnings`, and the full test suite were re-verified clean after this
  pass's changes (`tinybridge-core` grew from 207 to 211 tests; everything else unchanged).
