//! The sandbox: a default-deny capability set for one process launch.
//!
//! The capability set is `{ fs_read, fs_write, net, spawn, time_ms,
//! memory_mb, output_bytes }`. Anything not on the allowlist is denied by
//! default, including output past the cap. Enforcement is threefold:
//!
//! - the runtime's file entry points consult the allowlist (canonical paths,
//!   resolved at launch) before opening anything;
//! - Windows enforces memory, process count and kill-on-close with a Job
//!   Object; the POSIX hosts set rlimits for the child;
//! - on Linux/x86-64 a seccomp filter denies kernel interfaces the capability
//!   model never grants (tracing, module loading, mount and namespace changes);
//! - time and output are measured by the driver that launches the child.
//!
//! A denied capability is `E1900` naming the capability; a breached limit is
//! `E1901` naming the limit. Both OSes or it is not a sandbox.

/// The capability set one launch runs with.
#[derive(Clone, Debug)]
pub struct CapabilitySet {
    /// Canonical paths the program may read.
    pub fs_read: Vec<std::path::PathBuf>,
    /// Canonical paths the program may write.
    pub fs_write: Vec<std::path::PathBuf>,
    pub net: bool,
    pub spawn: bool,
    pub time_ms: u64,
    pub memory_mb: u64,
    pub output_bytes: u64,
}

impl Default for CapabilitySet {
    fn default() -> CapabilitySet {
        CapabilitySet {
            fs_read: Vec::new(),
            fs_write: Vec::new(),
            net: false,
            spawn: false,
            time_ms: 5000,
            memory_mb: 256,
            output_bytes: 1024 * 1024,
        }
    }
}

/// Canonicalise a `--allow-*` root, so the allowlist check is a prefix test
/// on real paths rather than a string test on spellings. The `\\?\` verbatim
/// prefix Rust's canonicalise adds on Windows is stripped, because the
/// runtime's own canonicalisation (`GetFullPathNameA`) does not add it.
pub fn canonical_root(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let text = canonical.to_string_lossy().into_owned();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
    Ok(std::path::PathBuf::from(text))
}

/// Whether `path` is inside one of the allowlisted `roots`.
pub fn allowed(roots: &[std::path::PathBuf], path: &std::path::Path) -> bool {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    roots.iter().any(|root| canonical.starts_with(root))
}

/// The environment a sandboxed child runs with: the capability set as
/// variables the runtime reads, so there is no second channel.
pub fn sandbox_env(capabilities: &CapabilitySet) -> Vec<(String, String)> {
    let join = |roots: &[std::path::PathBuf]| {
        roots
            .iter()
            .map(|root| root.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(";")
    };
    vec![
        ("YASHY_SANDBOX".to_string(), "1".to_string()),
        (
            "YASHY_SANDBOX_READ".to_string(),
            join(&capabilities.fs_read),
        ),
        (
            "YASHY_SANDBOX_WRITE".to_string(),
            join(&capabilities.fs_write),
        ),
        (
            "YASHY_SANDBOX_NET".to_string(),
            if capabilities.net { "1" } else { "0" }.to_string(),
        ),
        (
            "YASHY_SANDBOX_SPAWN".to_string(),
            if capabilities.spawn { "1" } else { "0" }.to_string(),
        ),
        (
            "YASHY_SANDBOX_TIME_MS".to_string(),
            capabilities.time_ms.to_string(),
        ),
        (
            "YASHY_SANDBOX_MEMORY_MB".to_string(),
            capabilities.memory_mb.to_string(),
        ),
        (
            "YASHY_SANDBOX_OUTPUT".to_string(),
            capabilities.output_bytes.to_string(),
        ),
    ]
}

/// Windows: create the job object with the limits. The caller assigns the
/// child process to it after spawn via [`assign_child`].
#[cfg(target_os = "windows")]
pub fn windows_job(capabilities: &CapabilitySet) -> std::io::Result<usize> {
    #[repr(C)]
    struct JobObjectLimits {
        per_process_memory: usize,
        job_memory: usize,
        cpu_rate: u32,
        affinity: usize,
        flags: u32,
        min_rate: u32,
        active_processes: u32,
    }
    unsafe extern "system" {
        fn CreateJobObjectW(
            security: *const std::ffi::c_void,
            name: *const u16,
        ) -> *mut std::ffi::c_void;
        fn SetInformationJobObject(
            job: *mut std::ffi::c_void,
            info_type: u32,
            info: *const std::ffi::c_void,
            length: u32,
        ) -> i32;
    }
    const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x8;
    const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x100;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let limits = JobObjectLimits {
            per_process_memory: 0,
            job_memory: capabilities.memory_mb as usize * 1024 * 1024,
            cpu_rate: 0,
            affinity: 0,
            flags: JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_JOB_MEMORY
                | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            min_rate: 0,
            active_processes: 64,
        };
        let ok = SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            &limits as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JobObjectLimits>() as u32,
        );
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job as usize)
    }
}

#[cfg(target_os = "windows")]
use std::os::windows::io::AsRawHandle;

/// Windows: assign a spawned child to the job `windows_job` created.
#[cfg(target_os = "windows")]
pub fn assign_child(job: usize, child: &std::process::Child) -> std::io::Result<()> {
    unsafe extern "system" {
        fn AssignProcessToJobObject(
            job: *mut std::ffi::c_void,
            process: *mut std::ffi::c_void,
        ) -> i32;
    }
    let process = child.as_raw_handle() as *mut std::ffi::c_void;
    let ok = unsafe { AssignProcessToJobObject(job as *mut _, process) };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// A Linux/x86-64 seccomp deny-list, installed in the child before exec.
///
/// This is a second line of defence, not a second capability model: the
/// runtime still checks paths, network and spawn by name, and the driver still
/// bounds time and output. What the filter adds is a kernel-level refusal of
/// interfaces a capability check cannot reach — tracing another process,
/// loading a module, mounting a filesystem or entering a namespace. Everything
/// else is allowed, so the language's normal syscalls (mmap, futex, clone,
/// read, write and exec of the program itself) keep working.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux_seccomp {
    use std::io;

    #[repr(C)]
    struct SockFilter {
        code: u16,
        jt: u8,
        jf: u8,
        k: u32,
    }

    #[repr(C)]
    struct SockFprog {
        len: u16,
        filter: *const SockFilter,
    }

    const BPF_LD_W_ABS: u16 = 0x20;
    const BPF_JEQ_K: u16 = 0x15;
    const BPF_RET_K: u16 = 0x06;
    const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
    const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
    const PR_SET_NO_NEW_PRIVS: std::os::raw::c_int = 38;
    const SECCOMP_SET_MODE_FILTER: std::os::raw::c_long = 1;
    const SYS_SECCOMP: std::os::raw::c_long = 317;
    const EPERM: u32 = 1;

    /// x86-64 syscall numbers the capability model never grants.
    pub(super) const DENIED: &[u32] = &[
        101, // ptrace
        310, // process_vm_readv
        311, // process_vm_writev
        321, // bpf
        298, // perf_event_open
        323, // userfaultfd
        105, // init_module
        176, // delete_module
        313, // finit_module
        104, // kexec_load
        320, // kexec_file_load
        169, // reboot
        174, // swapon
        175, // swapoff
        40,  // mount
        166, // umount2
        155, // pivot_root
        161, // chroot
        308, // setns
        272, // unshare
        172, // iopl
        173, // ioperm
        103, // syslog
        163, // acct
        60,  // quotactl
        139, // sysfs
    ];

    /// One BPF instruction per entry, plus the load and the final allow.
    fn program() -> Vec<SockFilter> {
        let mut instructions = vec![SockFilter {
            code: BPF_LD_W_ABS,
            jt: 0,
            jf: 0,
            k: 0, // seccomp_data.nr
        }];
        for nr in DENIED {
            instructions.push(SockFilter {
                code: BPF_JEQ_K,
                jt: 0,
                jf: 1,
                k: *nr,
            });
            instructions.push(SockFilter {
                code: BPF_RET_K,
                jt: 0,
                jf: 0,
                k: SECCOMP_RET_ERRNO | EPERM,
            });
        }
        instructions.push(SockFilter {
            code: BPF_RET_K,
            jt: 0,
            jf: 0,
            k: SECCOMP_RET_ALLOW,
        });
        instructions
    }

    extern "C" {
        fn prctl(option: std::os::raw::c_int, ...) -> std::os::raw::c_int;
        fn syscall(number: std::os::raw::c_long, ...) -> std::os::raw::c_long;
    }

    /// Fail closed: a filter the kernel refuses means the program does not
    /// start, rather than a sandbox that silently has no syscall layer.
    pub(super) fn install() -> io::Result<()> {
        let instructions = program();
        let filter = SockFprog {
            len: instructions.len() as u16,
            filter: instructions.as_ptr(),
        };
        unsafe {
            if prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if syscall(SYS_SECCOMP, SECCOMP_SET_MODE_FILTER, 0, &filter) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_filter_denies_each_listed_syscall_and_allows_the_rest() {
            let instructions = program();
            assert_eq!(instructions.len(), 1 + DENIED.len() * 2 + 1);
            assert_eq!(instructions[0].code, BPF_LD_W_ABS);
            for (index, nr) in DENIED.iter().enumerate() {
                let compare = &instructions[1 + index * 2];
                let ret = &instructions[2 + index * 2];
                assert_eq!(compare.code, BPF_JEQ_K);
                assert_eq!(compare.k, *nr);
                assert_eq!(compare.jf, 1, "a non-match skips the refusal");
                assert_eq!(ret.k, SECCOMP_RET_ERRNO | EPERM);
            }
            let last = instructions.last().expect("an allow instruction");
            assert_eq!(last.k, SECCOMP_RET_ALLOW);
        }

        #[test]
        fn execve_is_not_denied_because_the_filter_is_installed_before_exec() {
            assert!(!DENIED.contains(&59));  // execve
            assert!(!DENIED.contains(&322)); // execveat
        }
    }
}

/// Apply to a not-yet-spawned command (Linux rlimits; on Windows use
/// [`windows_job`] + [`assign_child`] around the spawn).
pub fn apply_limits(
    command: &mut std::process::Command,
    capabilities: &CapabilitySet,
) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let _ = command;
        let _ = capabilities;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        linux_apply(command, capabilities)
    }
}

/// POSIX (Linux and Darwin): rlimits in the child before exec.
#[cfg(not(target_os = "windows"))]
pub fn linux_apply(
    command: &mut std::process::Command,
    capabilities: &CapabilitySet,
) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    #[repr(C)]
    struct Rlimit {
        cur: u64,
        max: u64,
    }
    unsafe extern "C" {
        fn setrlimit(resource: i32, new_limit: *const Rlimit) -> i32;
    }
    // The `RLIMIT_*` values are ABI, not portable: Darwin inserts `RLIMIT_AS`
    // at 5 and puts `RLIMIT_NPROC` at 7, where Linux puts them at 9 and 6.
    // Handing Darwin Linux's 9 names a resource outside its enum, `setrlimit`
    // answers `EINVAL`, the pre-exec hook fails and *every* sandboxed program
    // refuses to start. `RLIMIT_CPU` happens to be 0 on both.
    const RLIMIT_CPU: i32 = 0;
    #[cfg(target_os = "macos")]
    const RLIMIT_AS: i32 = 5;
    #[cfg(not(target_os = "macos"))]
    const RLIMIT_AS: i32 = 9;
    #[cfg(target_os = "macos")]
    const RLIMIT_NPROC: i32 = 7;
    #[cfg(not(target_os = "macos"))]
    const RLIMIT_NPROC: i32 = 6;
    let memory = capabilities.memory_mb * 1024 * 1024;
    let cpu = capabilities.time_ms / 1000 + 1;
    unsafe {
        command.pre_exec(move || {
            let apply = |resource: i32, limit: u64| -> std::io::Result<()> {
                let rlimit = Rlimit {
                    cur: limit,
                    max: limit,
                };
                if setrlimit(resource, &rlimit) != 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            };
            // The address-space limit is best effort. Darwin accepts
            // `RLIMIT_AS` but does not enforce it the way Linux does, and a
            // limit the platform ignores must not refuse to start the
            // program. The bound that holds on every OS is the runtime's
            // live-allocation cap (`YASHY_SANDBOX_MEMORY_MB`), which is what
            // `alloc_bytes` past the cap trips.
            let _ = apply(RLIMIT_AS, memory);
            apply(RLIMIT_CPU, cpu)?;
            apply(RLIMIT_NPROC, 64)?;
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            linux_seccomp::install()?;
            Ok(())
        });
    }
    Ok(())
}
