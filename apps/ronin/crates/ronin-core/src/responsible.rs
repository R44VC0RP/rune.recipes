//! Owning the Bluetooth permission on macOS.
//!
//! macOS asks the *responsible* process for Bluetooth permission: for a binary started from a
//! terminal or an agent host, that is the host. A host without an `NSBluetoothAlwaysUsageDescription`
//! gets the process killed the moment CoreBluetooth starts. [`own_permission`] re-launches the
//! current executable with responsibility disclaimed (as Chromium does for its helpers), so macOS
//! asks about this program itself, using the Info.plist embedded in its binary.
#![allow(unsafe_code)]

/// Set in the re-launched child, so it doesn't re-launch again.
const MARK: &str = "RONIN_OWN_PERMISSION";

/// Call first thing in `main`. On macOS, unless already done, runs this program again as its own
/// responsible process, waits for it and exits with its status; returns only in that child, or
/// when re-launching isn't possible (then the program carries on as it is).
pub fn own_permission() {
    #[cfg(target_os = "macos")]
    mac::relaunch();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;

    unsafe extern "C" {
        // libSystem, macOS 10.14+.
        fn responsibility_spawnattrs_setdisclaim(attr: *mut libc::posix_spawnattr_t, disclaim: libc::c_int) -> libc::c_int;
    }

    fn cstring(s: &std::ffi::OsStr) -> Option<CString> {
        CString::new(s.as_bytes()).ok()
    }

    pub fn relaunch() {
        if std::env::var_os(super::MARK).is_some() {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let Some(path) = cstring(exe.as_os_str()) else { return };
        let Some(args) = std::env::args_os().map(|a| cstring(&a)).collect::<Option<Vec<_>>>() else { return };
        let mut env: Vec<CString> = Vec::new();
        for (k, v) in std::env::vars_os() {
            let mut kv = k;
            kv.push("=");
            kv.push(v);
            let Some(c) = cstring(&kv) else { return };
            env.push(c);
        }
        let Some(mark) = CString::new(format!("{}=1", super::MARK)).ok() else { return };
        env.push(mark);
        let mut argv: Vec<*mut libc::c_char> = args.iter().map(|a| a.as_ptr().cast_mut()).collect();
        argv.push(std::ptr::null_mut());
        let mut envp: Vec<*mut libc::c_char> = env.iter().map(|e| e.as_ptr().cast_mut()).collect();
        envp.push(std::ptr::null_mut());

        // SAFETY: every pointer passed lives until posix_spawn returns: `path`, `args` and `env`
        // own the strings and `argv`/`envp` are null-terminated. `attr` is initialised before
        // use and destroyed after.
        let pid = unsafe {
            let mut attr: libc::posix_spawnattr_t = std::ptr::null_mut();
            if libc::posix_spawnattr_init(&mut attr) != 0 {
                return;
            }
            let mut pid: libc::pid_t = 0;
            let ok = responsibility_spawnattrs_setdisclaim(&mut attr, 1) == 0
                && libc::posix_spawn(&mut pid, path.as_ptr(), std::ptr::null(), &attr, argv.as_ptr(), envp.as_ptr()) == 0;
            libc::posix_spawnattr_destroy(&mut attr);
            if !ok {
                return;
            }
            pid
        };
        // The child shares the terminal's process group, so it gets Ctrl-C itself; the parent
        // only waits.
        // SAFETY: plain libc calls on a child this process spawned.
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_IGN);
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
            let mut status: libc::c_int = 0;
            loop {
                let r = libc::waitpid(pid, &mut status, 0);
                if r == pid {
                    break;
                }
                if r == -1 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                    std::process::exit(1);
                }
            }
            let code = if libc::WIFEXITED(status) {
                libc::WEXITSTATUS(status)
            } else if libc::WIFSIGNALED(status) {
                128 + libc::WTERMSIG(status)
            } else {
                1
            };
            std::process::exit(code);
        }
    }
}
