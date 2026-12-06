//! Linux namespace isolation for a verified Console workspace.

use serde::Deserialize;
use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Read,
    Edit,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Checkout {
    pub root: PathBuf,
    pub root_identity: String,
    pub git_paths: Vec<PathBuf>,
    pub git_identities: Vec<String>,
    pub mode: Mode,
}

const RESOLVE_BENEATH: u64 = 0x08;
const RESOLVE_NO_SYMLINKS: u64 = 0x04;
const OPEN_TREE_CLONE: libc::c_uint = 1;
const MOVE_MOUNT_F_EMPTY_PATH: libc::c_uint = 4;
const MOUNT_ATTR_RDONLY: u64 = 1;
const MOUNT_ATTR_NOSUID: u64 = 2;
const MOUNT_ATTR_NODEV: u64 = 4;
const CLOSE_RANGE_CLOEXEC: libc::c_uint = 4;
const LANDLOCK_CREATE_RULESET_VERSION: libc::c_uint = 1;
const LANDLOCK_SCOPE_ABI: libc::c_long = 6;
const LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1;
const LANDLOCK_SCOPE_SIGNAL: u64 = 2;

#[repr(C)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

#[repr(C)]
struct MountAttr {
    set: u64,
    clear: u64,
    propagation: u64,
    userns_fd: u64,
}

#[repr(C)]
struct ScopeRuleset {
    fs: u64,
    net: u64,
    scoped: u64,
}

#[repr(C)]
struct CapHeader {
    version: u32,
    pid: i32,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct CapData {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

fn path_cstr(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| invalid("A sandbox path contains a null byte"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn syscall_result(result: libc::c_long, step: &str) -> io::Result<libc::c_long> {
    if result == -1 {
        let error = io::Error::last_os_error();
        return Err(io::Error::new(error.kind(), format!("{step}: {error}")));
    }
    Ok(result)
}

fn open_path(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)
}

fn relative_in_home<'a>(home: &Path, path: &'a Path) -> io::Result<&'a Path> {
    let relative = path
        .strip_prefix(home)
        .map_err(|_| invalid("Workspace is outside the SSH home"))?;
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        || relative
            .components()
            .any(|part| matches!(part, Component::Normal(name) if name == ".galaris"))
        || relative.starts_with(".config/systemd")
        || Path::new(".config/systemd").starts_with(relative)
        || relative.starts_with(".ssh")
        || relative.starts_with(".gitconfig")
        || relative.starts_with(".config/git")
    {
        return Err(invalid(
            "Workspace overlaps the SSH account's protected files",
        ));
    }
    Ok(relative)
}

fn open_beneath(home: &File, relative: &Path, directory: bool) -> io::Result<File> {
    let path = path_cstr(relative)?;
    let flags = libc::O_PATH | libc::O_CLOEXEC | if directory { libc::O_DIRECTORY } else { 0 };
    let how = OpenHow {
        flags: flags as u64,
        mode: 0,
        resolve: RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS,
    };
    // The kernel resolves the entire relative path against an already opened home.
    let raw = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            home.as_raw_fd(),
            path.as_ptr(),
            &how,
            size_of::<OpenHow>(),
        )
    };
    let fd = syscall_result(raw, "Opening an approved sandbox path")?;
    Ok(unsafe { File::from_raw_fd(fd as i32) })
}

struct WorkspaceMount {
    destination: PathBuf,
    source: File,
}

impl Checkout {
    fn open_mounts(&self, home_path: &Path, home: &File) -> io::Result<Vec<WorkspaceMount>> {
        if self.git_paths.len() > 4 || self.git_paths.len() != self.git_identities.len() {
            return Err(invalid("The workspace has invalid Git metadata paths"));
        }
        let mut paths: Vec<_> = std::iter::once((&self.root, &self.root_identity))
            .chain(self.git_paths.iter().zip(&self.git_identities))
            .collect();
        paths.sort_by_key(|(path, _)| path.components().count());
        let mut mounts: Vec<WorkspaceMount> = Vec::new();
        for (path, expected) in paths {
            let relative = relative_in_home(home_path, path)?;
            let source = open_beneath(home, relative, true)?;
            let info = source.metadata()?;
            if *expected != format!("{}:{}", info.dev(), info.ino()) {
                return Err(invalid(
                    "A Git workspace path changed since it was authorized",
                ));
            }
            if !mounts
                .iter()
                .any(|mount| path.starts_with(&mount.destination))
            {
                mounts.push(WorkspaceMount {
                    destination: path.clone(),
                    source,
                });
            }
        }
        Ok(mounts)
    }
}

fn enter_namespaces(uid: libc::uid_t, gid: libc::gid_t, mode: Mode) -> io::Result<()> {
    // This runs in the dedicated, single-threaded authorization process.
    syscall_result(
        unsafe { libc::unshare(libc::CLONE_NEWUSER) }.into(),
        "Creating the editor user namespace",
    )?;
    fs::write("/proc/self/setgroups", "deny").map_err(|err| {
        io::Error::new(
            err.kind(),
            format!("Disabling supplementary group changes: {err}"),
        )
    })?;
    for (name, id) in [("uid", uid), ("gid", gid)] {
        fs::write(format!("/proc/self/{name}_map"), format!("{id} {id} 1\n")).map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("Mapping the SSH account's {name}: {err}"),
            )
        })?;
    }
    let mut flags =
        libc::CLONE_NEWNS | libc::CLONE_NEWIPC | libc::CLONE_NEWUTS | libc::CLONE_NEWPID;
    if mode == Mode::Read {
        flags |= libc::CLONE_NEWNET;
    }
    syscall_result(
        unsafe { libc::unshare(flags) }.into(),
        "Creating the editor mount and process namespaces",
    )?;
    mount(
        None,
        Path::new("/"),
        None,
        libc::MS_REC | libc::MS_PRIVATE,
        None,
    )
}

fn mount(
    source: Option<&CStr>,
    dest: &Path,
    kind: Option<&CStr>,
    flags: libc::c_ulong,
    data: Option<&CStr>,
) -> io::Result<()> {
    let target = path_cstr(dest)?;
    let result = unsafe {
        libc::mount(
            source.map_or(std::ptr::null(), CStr::as_ptr),
            target.as_ptr(),
            kind.map_or(std::ptr::null(), CStr::as_ptr),
            flags,
            data.map_or(std::ptr::null(), CStr::as_ptr).cast(),
        )
    };
    syscall_result(
        result.into(),
        &format!("Mounting sandbox path {}", dest.display()),
    )
    .map(|_| ())
}

fn install_mount(source: &File, dest: &Path, readonly: bool, device: bool) -> io::Result<()> {
    if source.metadata()?.is_dir() {
        fs::create_dir_all(dest)?;
    } else {
        fs::create_dir_all(
            dest.parent()
                .ok_or_else(|| invalid("Sandbox mount has no parent"))?,
        )?;
        File::create_new(dest)?;
    }
    // Clone only the approved tree, without any nested mounts from the host.
    let raw = unsafe {
        libc::syscall(
            libc::SYS_open_tree,
            source.as_raw_fd(),
            c"".as_ptr(),
            OPEN_TREE_CLONE | libc::O_CLOEXEC as u32 | libc::AT_EMPTY_PATH as u32,
        )
    };
    let fd = syscall_result(
        raw,
        &format!("Cloning the approved mount at {}", dest.display()),
    )?;
    let tree = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    let attr = MountAttr {
        set: MOUNT_ATTR_NOSUID
            | if readonly { MOUNT_ATTR_RDONLY } else { 0 }
            | if device { 0 } else { MOUNT_ATTR_NODEV },
        clear: 0,
        propagation: 0,
        userns_fd: 0,
    };
    let result = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            tree.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            &attr,
            size_of::<MountAttr>(),
        )
    };
    syscall_result(result, "Restricting a sandbox mount")?;
    let target = path_cstr(dest)?;
    let result = unsafe {
        libc::syscall(
            libc::SYS_move_mount,
            tree.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            MOVE_MOUNT_F_EMPTY_PATH,
        )
    };
    syscall_result(result, "Installing an approved sandbox mount")?;
    if readonly {
        let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        let result = unsafe { libc::statvfs(target.as_ptr(), info.as_mut_ptr()) };
        syscall_result(result.into(), "Verifying a read-only editor mount")?;
        if unsafe { info.assume_init() }.f_flag & libc::ST_RDONLY == 0 {
            return Err(io::Error::other(format!(
                "The kernel did not enforce read-only access to {}",
                dest.display()
            )));
        }
    }
    Ok(())
}

fn install_system_files(
    new_root: &Path,
    uid: libc::uid_t,
    gid: libc::gid_t,
    home: &Path,
    username: &str,
) -> io::Result<()> {
    install_mount(
        &open_path(Path::new("/usr"))?,
        &new_root.join("usr"),
        true,
        false,
    )?;
    for name in ["bin", "sbin", "lib", "lib64"] {
        let source = Path::new("/").join(name);
        match fs::canonicalize(&source) {
            Ok(actual) if actual.starts_with("/usr") => {
                symlink(actual.strip_prefix("/").unwrap(), new_root.join(name))?
            }
            Ok(_) => install_mount(&open_path(&source)?, &new_root.join(name), true, false)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    fs::create_dir_all(new_root.join("etc"))?;
    for name in [
        "ssl/certs",
        "resolv.conf",
        "hosts",
        "nsswitch.conf",
        "localtime",
    ] {
        match open_path(&Path::new("/etc").join(name)) {
            Ok(source) => install_mount(&source, &new_root.join("etc").join(name), true, false)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    let home_text = home
        .to_str()
        .ok_or_else(|| invalid("The SSH home must be UTF-8"))?;
    if home_text.contains([':', '\n', '\r']) {
        return Err(invalid(
            "The SSH home cannot be represented in the editor account file",
        ));
    }
    fs::write(
        new_root.join("etc/passwd"),
        format!("{username}:x:{uid}:{gid}:Console:{home_text}:/bin/bash\n"),
    )?;
    fs::write(new_root.join("etc/group"), format!("{username}:x:{gid}:\n"))?;

    fs::create_dir_all(new_root.join("dev/pts"))?;
    for name in ["null", "zero", "random", "urandom"] {
        install_mount(
            &open_path(&Path::new("/dev").join(name))?,
            &new_root.join("dev").join(name),
            false,
            true,
        )?;
    }
    let pts = new_root.join("dev/pts");
    mount(
        None,
        &pts,
        Some(c"devpts"),
        libc::MS_NOSUID | libc::MS_NOEXEC,
        Some(c"newinstance,mode=0600,ptmxmode=0666"),
    )?;
    symlink("pts/ptmx", new_root.join("dev/ptmx"))?;
    symlink("/proc/self/fd", new_root.join("dev/fd"))?;
    fs::create_dir(new_root.join("tmp"))?;
    mount(
        None,
        &new_root.join("tmp"),
        Some(c"tmpfs"),
        libc::MS_NOSUID | libc::MS_NODEV,
        Some(c"mode=1777,size=256m"),
    )?;
    Ok(())
}

fn landlock_scopes_available() -> io::Result<bool> {
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<ScopeRuleset>(),
            0_usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if version != -1 {
        return Ok(version >= LANDLOCK_SCOPE_ABI);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOSYS | libc::EOPNOTSUPP) => Ok(false),
        _ => Err(io::Error::new(
            error.kind(),
            format!("Checking Landlock support for the editor: {error}"),
        )),
    }
}

fn restrict_process(mode: Mode) -> io::Result<()> {
    syscall_result(
        unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) }.into(),
        "Preventing attachment to the editor namespace supervisor",
    )?;
    for capability in 0..64 {
        let result = unsafe { libc::prctl(libc::PR_CAPBSET_DROP, capability, 0, 0, 0) };
        if result == -1 && io::Error::last_os_error().raw_os_error() != Some(libc::EINVAL) {
            return syscall_result(result.into(), "Dropping editor capability bounds").map(|_| ());
        }
    }
    syscall_result(
        unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }.into(),
        "Disabling editor privilege gains",
    )?;
    if mode == Mode::Edit && landlock_scopes_available()? {
        // Editable workspaces retain network access for Git. Isolate host abstract
        // sockets and signals, which are outside the filesystem mount boundary.
        let rules = ScopeRuleset {
            fs: 0,
            net: 0,
            scoped: LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET | LANDLOCK_SCOPE_SIGNAL,
        };
        let raw = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &rules,
                size_of::<ScopeRuleset>(),
                0,
            )
        };
        let fd = syscall_result(
            raw,
            "Creating the Landlock scope required for editor network access",
        )?;
        let ruleset = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        let result =
            unsafe { libc::syscall(libc::SYS_landlock_restrict_self, ruleset.as_raw_fd(), 0) };
        syscall_result(result, "Applying the editor Landlock scope")?;
    }
    let header = CapHeader {
        version: 0x2008_0522,
        pid: 0,
    };
    let caps = [CapData {
        effective: 0,
        permitted: 0,
        inheritable: 0,
    }; 2];
    syscall_result(
        unsafe { libc::syscall(libc::SYS_capset, &header, caps.as_ptr()) },
        "Dropping effective, permitted and inheritable editor capabilities",
    )?;
    // Only the child program's standard streams cross the mount boundary.
    syscall_result(
        unsafe { libc::syscall(libc::SYS_close_range, 3_u32, u32::MAX, CLOSE_RANGE_CLOEXEC) },
        "Closing inherited sandbox file descriptors",
    )?;
    Ok(())
}

fn wait(pid: libc::pid_t) -> io::Result<i32> {
    loop {
        let mut status = 0;
        let reaped = unsafe { libc::waitpid(-1, &mut status, 0) };
        if reaped == pid {
            return Ok(status);
        }
        if reaped == -1 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return syscall_result(reaped.into(), "Waiting for the sandbox process")
                .map(|_| status);
        }
    }
}

fn wait_for_editor(pid: libc::pid_t, lease: Option<(&Path, &Path)>) -> io::Result<i32> {
    let mut channel = libc::pollfd {
        fd: if lease.is_some() {
            -1
        } else {
            libc::STDIN_FILENO
        },
        events: 0,
        revents: 0,
    };
    let mut closing_at = None;
    let started = Instant::now();
    loop {
        let mut status = 0;
        let reaped = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if reaped == pid {
            return Ok(if closing_at.is_some() { 0 } else { status });
        }
        if reaped == -1 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return syscall_result(reaped.into(), "Waiting for the isolated editor")
                .map(|_| status);
        }
        if closing_at.is_some_and(|start: Instant| start.elapsed() >= Duration::from_secs(5)) {
            let stopped = unsafe { libc::kill(pid, libc::SIGKILL) };
            if stopped == -1 && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
                syscall_result(stopped.into(), "Stopping the isolated editor")?;
            }
            wait(pid)?;
            return Ok(0);
        }
        let ready = unsafe { libc::poll(&mut channel, 1, 100) };
        if ready == -1 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        syscall_result(ready.into(), "Watching the signed editor SSH channel")?;
        let expired = lease.is_some_and(|(path, log)| {
            if let Ok(info) = fs::metadata(log)
                && info.len() > 1024 * 1024
                && let Ok(file) = OpenOptions::new().write(true).open(log)
            {
                let _ = file.set_len(0);
            }
            started.elapsed() > Duration::from_secs(86400)
                || fs::metadata(path)
                    .and_then(|info| info.modified())
                    .map_or(true, |time| {
                        time.elapsed()
                            .is_ok_and(|age| age > Duration::from_secs(600))
                    })
        });
        if (ready > 0 || expired) && closing_at.is_none() {
            let stopped = unsafe { libc::kill(pid, libc::SIGTERM) };
            if stopped == -1 && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
                syscall_result(stopped.into(), "Closing the isolated editor")?;
            }
            closing_at = Some(Instant::now());
            channel.fd = -1;
        }
    }
}

static STOP_EDITOR: AtomicBool = AtomicBool::new(false);

extern "C" fn request_stop(_: libc::c_int) {
    STOP_EDITOR.store(true, Ordering::Relaxed);
}

fn wait_for_program(pid: libc::pid_t) -> io::Result<i32> {
    loop {
        if STOP_EDITOR.swap(false, Ordering::Relaxed) {
            // The editor starts its own process group. Its namespace init
            // remains alive until the main process can flush its profile.
            unsafe { libc::kill(-pid, libc::SIGTERM) };
        }
        let mut status = 0;
        let reaped = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if reaped == pid {
            return Ok(status);
        }
        if reaped == -1 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return syscall_result(reaped.into(), "Waiting for the sandbox program")
                .map(|_| status);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn enter_root(new_root: &Path) -> io::Result<()> {
    fs::create_dir(new_root.join("proc"))?;
    mount(
        None,
        &new_root.join("proc"),
        Some(c"proc"),
        libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC | libc::MS_RDONLY,
        Some(c"subset=pid"),
    )?;
    let old = new_root.join(".previous-root");
    fs::create_dir(&old)?;
    let root = path_cstr(new_root)?;
    let previous_root = path_cstr(&old)?;
    let result =
        unsafe { libc::syscall(libc::SYS_pivot_root, root.as_ptr(), previous_root.as_ptr()) };
    syscall_result(result, "Switching to the isolated editor filesystem")?;
    std::env::set_current_dir("/")?;
    syscall_result(
        unsafe { libc::umount2(c"/.previous-root".as_ptr(), libc::MNT_DETACH) }.into(),
        "Detaching the host filesystem from the editor",
    )?;
    fs::remove_dir("/.previous-root")?;
    Ok(())
}

pub struct EditorMounts<'a> {
    pub distribution: &'a Path,
    pub socket: &'a Path,
    pub lease: Option<(&'a Path, &'a Path)>,
}

pub fn run(
    home_path: &Path,
    staging: &Path,
    profile: &Path,
    editor: Option<EditorMounts<'_>>,
    checkout: &Checkout,
    mut command: Command,
) -> io::Result<ExitStatus> {
    let watch_channel = editor.is_some();
    let lease = editor.as_ref().and_then(|mounts| mounts.lease);
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    let home = open_path(home_path)?;
    if home.metadata()?.uid() != uid || home_path == Path::new("/") {
        return Err(invalid(
            "The Console editor must run under the account that owns its home",
        ));
    }
    checkout.open_mounts(home_path, &home)?;
    if uid < 1000 {
        return Err(invalid(
            "The Console editor requires a non-system SSH account",
        ));
    }
    // Read the original account before the private /etc/passwd is mounted.
    let account = unsafe { libc::getpwuid(uid) };
    let username = if account.is_null() || unsafe { (*account).pw_name.is_null() } {
        // The SSH daemon can resolve a directory account through host NSS even if the
        // static helper cannot load the host's NSS provider.
        std::env::var("LOGNAME")
            .or_else(|_| std::env::var("USER"))
            .map_err(|_| invalid("Cannot determine the current SSH account name"))?
    } else {
        unsafe { CStr::from_ptr((*account).pw_name) }
            .to_str()
            .map_err(|_| invalid("The SSH account name must be UTF-8"))?
            .to_owned()
    };
    if username.is_empty() || username.contains([':', '\n', '\r']) {
        return Err(invalid(
            "The SSH account name cannot be represented in the editor",
        ));
    }
    for directory in [staging, profile] {
        let mut builder = fs::DirBuilder::new();
        match builder.mode(0o700).create(directory) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        let info = fs::symlink_metadata(directory)?;
        if !info.is_dir() || info.uid() != uid || info.mode() & 0o077 != 0 {
            return Err(invalid(
                "The editor staging and profile directories must be private",
            ));
        }
    }
    enter_namespaces(uid, gid, checkout.mode)?;
    // Mount handles obtained before unshare refer to the parent mount namespace.
    // Reopen under the new namespace and verify the authorized inode again.
    let home = open_path(home_path)?;
    let workspace_mounts = checkout.open_mounts(home_path, &home)?;
    let profile = open_path(profile)?;
    mount(
        None,
        staging,
        Some(c"tmpfs"),
        libc::MS_NOSUID | libc::MS_NODEV,
        Some(c"mode=0700,size=16m"),
    )?;
    install_system_files(staging, uid, gid, home_path, &username)?;
    let mut workspace_root = staging.to_path_buf();
    workspace_root.push(
        home_path
            .strip_prefix("/")
            .map_err(|_| invalid("Invalid SSH home"))?,
    );
    if workspace_root.exists() {
        return Err(invalid(
            "The SSH home overlaps a reserved editor sandbox path",
        ));
    }
    fs::create_dir_all(&workspace_root)?;
    for entry in workspace_mounts {
        let relative = entry
            .destination
            .strip_prefix(home_path)
            .map_err(|_| invalid("Invalid workspace path"))?;
        install_mount(
            &entry.source,
            &workspace_root.join(relative),
            checkout.mode == Mode::Read,
            false,
        )?;
    }
    if checkout.mode == Mode::Edit {
        for file in [".gitconfig", ".ssh", ".config/git"] {
            match open_beneath(&home, Path::new(file), false) {
                Ok(source) => install_mount(&source, &workspace_root.join(file), true, false)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
        }
    }
    install_mount(&profile, &staging.join("profile"), false, false)?;
    if let Some(editor) = editor {
        install_mount(
            &open_path(editor.distribution)?,
            &staging.join("opt/galaris-vscode"),
            true,
            false,
        )?;
        install_mount(
            &open_path(editor.socket)?,
            &staging.join("socket"),
            false,
            false,
        )?;
    }
    drop(home);
    drop(profile);
    command
        .stdin(Stdio::null())
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", home_path)
        .env("LANG", "C.UTF-8")
        .env("SHELL", "/bin/bash")
        .env("USER", &username)
        .env("LOGNAME", &username)
        .env("XDG_CONFIG_HOME", "/profile/config")
        .env("XDG_CACHE_HOME", "/profile/cache")
        .env("XDG_DATA_HOME", "/profile/data")
        .env(
            "GIT_OPTIONAL_LOCKS",
            if checkout.mode == Mode::Edit {
                "1"
            } else {
                "0"
            },
        )
        .current_dir(&checkout.root);
    // The first child enters the new PID namespace and acts as its init.
    // There are no other threads when this code runs.
    let mut life = [0; 2];
    syscall_result(
        unsafe { libc::pipe2(life.as_mut_ptr(), libc::O_CLOEXEC) }.into(),
        "Creating an editor lifetime pipe",
    )?;
    let monitor = unsafe { OwnedFd::from_raw_fd(life[0]) };
    let parent = unsafe { OwnedFd::from_raw_fd(life[1]) };
    let pid = unsafe { libc::fork() };
    syscall_result(pid.into(), "Starting the editor PID namespace")?;
    if pid != 0 {
        drop(monitor);
        let _parent = parent;
        use std::os::unix::process::ExitStatusExt;
        let status = if watch_channel {
            wait_for_editor(pid, lease)
        } else {
            wait(pid)
        };
        return status.map(ExitStatus::from_raw);
    }
    drop(parent);
    let result = (|| {
        syscall_result(
            unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) }.into(),
            "Binding editor lifetime to its supervisor",
        )?;
        let mut watch = libc::pollfd {
            fd: monitor.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        syscall_result(
            unsafe { libc::poll(&mut watch, 1, 0) }.into(),
            "Checking the editor supervisor",
        )?;
        if watch.revents != 0 {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "The editor supervisor exited",
            ));
        }
        drop(monitor);
        // pivot_root also changes the root of other processes in the same mount
        // namespace. Keep the supervisor's lease and log paths on the host side.
        syscall_result(
            unsafe { libc::unshare(libc::CLONE_NEWNS) }.into(),
            "Separating the editor mount namespace from its supervisor",
        )?;
        enter_root(staging)?;
        restrict_process(checkout.mode)?;
        let old_handler = unsafe {
            libc::signal(
                libc::SIGTERM,
                request_stop as *const () as libc::sighandler_t,
            )
        };
        if old_handler == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: this pre-exec hook calls only exec-safe syscalls and creates
        // an independent terminal session for VS Code's PTY support.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        wait_for_program(child.id() as i32)
    })();
    let code = match result {
        Ok(status) if libc::WIFEXITED(status) => libc::WEXITSTATUS(status),
        Ok(status) => 128 + libc::WTERMSIG(status),
        Err(error) => {
            eprintln!("{error}");
            1
        }
    };
    // Avoid returning to the authorization layer in the namespace init.
    unsafe { libc::_exit(code) }
}
