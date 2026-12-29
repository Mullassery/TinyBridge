#ifndef TINYBRIDGE_VZ_H
#define TINYBRIDGE_VZ_H

#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>

typedef struct TBVirtualMachine TBVirtualMachine;

typedef enum {
    TB_VM_STATE_STOPPED = 0,
    TB_VM_STATE_STARTING = 1,
    TB_VM_STATE_RUNNING = 2,
    TB_VM_STATE_STOPPING = 3,
    TB_VM_STATE_ERROR = 4,
} TBVMState;

typedef void (*TBVMStateCallback)(
    TBVirtualMachine *vm,
    TBVMState new_state,
    const char *error_message,
    void *user_data
);

typedef struct {
    const char *host_path;
    const char *mount_tag;
    bool read_only;
} TBVirtioFSConfig;

typedef struct {
    const char *kernel_path;
    const char *initrd_path;
    const char *cmdline;
    const char *disk_image_path;
    // Optional: a second, read-only storage device (e.g. a cloud-init
    // NoCloud seed ISO/image labeled "cidata"). NULL means no second disk
    // is attached. Needed because a raw cloud disk image with no
    // datasource has no way to set a login password or SSH key on first
    // boot - cloud-init's NoCloud datasource looks for exactly this kind
    // of labeled block device.
    const char *seed_image_path;
    // Optional: used only for real guest-IP detection (see
    // tb_vm_get_status's ip_address field) - matched against the "name="
    // field bootpd writes to /var/db/dhcpd_leases, which comes from the
    // guest's own DHCP host-name option. For this to actually resolve to
    // an IP, the guest's hostname (e.g. cloud-init's `hostname:` seed
    // field) must be set to the same value as this. NULL means no IP
    // detection is attempted (ip_address is left empty, never a guess).
    const char *vm_name;
    uint32_t cpu_count;
    uint64_t memory_bytes;
    bool enable_rosetta;
    uint32_t display_width;
    uint32_t display_height;
    TBVMStateCallback state_callback;
    void *user_data;
    // Optional: if set, a real VZVirtioConsoleDeviceConfiguration is
    // attached and its output is written to this file path -- lets a
    // caller actually observe kernel/init boot messages (matching the
    // `console=hvc0` kernel cmdline argument, which otherwise points to a
    // device that was never attached). NULL means no console attached.
    const char *serial_log_path;
    // Optional: real VirtioFS host<->guest directory shares, configured at
    // VM-creation time. Virtualization.framework has no API to hot-add a
    // share to an already-created VM (VZVirtioFileSystemDeviceConfiguration
    // must be in VZVirtualMachineConfiguration.directorySharingDevices
    // *before* VZVirtualMachine is constructed) -- that's why this lives
    // here rather than as a separate tb_vm_add_virtiofs-style call (see
    // that function's comment below for why it can't work). NULL +
    // count 0 means no shares.
    const TBVirtioFSConfig *virtiofs_shares;
    size_t virtiofs_share_count;
} TBVMConfig;

typedef struct {
    TBVMState state;
    double cpu_usage_pct;
    uint64_t memory_used_bytes;
    uint64_t memory_total_bytes;
    char ip_address[46];
} TBVMStatus;

TBVirtualMachine *tb_vm_create(const TBVMConfig *config);
int tb_vm_start(TBVirtualMachine *vm);
// Asks the guest to shut down and returns immediately. The guest may take a while or
// ignore it: poll tb_vm_get_status for TB_VM_STATE_STOPPED.
int tb_vm_stop(TBVirtualMachine *vm);
// Powers the VM off without giving the guest a chance to flush its disk.
int tb_vm_force_stop(TBVirtualMachine *vm);
void tb_vm_destroy(TBVirtualMachine *vm);

// Kept for ABI stability; always returns -2 ("not implemented"). Hot-adding a
// directory share to an already-created VM has no real Virtualization.framework
// API -- shares must be configured at VM-creation time via
// TBVMConfig.virtiofs_shares above instead.
int tb_vm_add_virtiofs(TBVirtualMachine *vm, const TBVirtioFSConfig *config);

int tb_vm_get_status(TBVirtualMachine *vm, TBVMStatus *out_status);
int tb_vm_get_ip(TBVirtualMachine *vm, char *buf, size_t buf_len);

int tb_vm_show_window(TBVirtualMachine *vm);
int tb_vm_hide_window(TBVirtualMachine *vm);

const char *tb_version(void);
bool tb_is_available(void);

#endif
