//! Use the installed headless converter with a fresh private user profile.
//! Neither a path supplied by a caller nor their shell environment reaches it.
use super::{INVALID, InferenceError};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const PROGRAM: &str = "/usr/lib/libreoffice/program/soffice.bin";
const PROFILE: &str = r#"<?xml version="1.0"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry">
<item oor:path="/org.openoffice.Office.Common/Security/Scripting">
<prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop>
<prop oor:name="DisableMacrosExecution" oor:op="fuse"><value>true</value></prop>
<prop oor:name="DisableActiveContent" oor:op="fuse"><value>true</value></prop>
<prop oor:name="DisableOLEAutomation" oor:op="fuse"><value>true</value></prop>
<prop oor:name="DisablePythonRuntime" oor:op="fuse"><value>true</value></prop>
</item></oor:items>"#;

struct Workspace(PathBuf);
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn format(name: &str, media: &str) -> Option<&'static str> {
    let ext = Path::new(name)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    let known = [
        "doc", "docx", "odt", "rtf", "xls", "xlsx", "ods", "ppt", "pptx", "odp", "odg",
    ];
    if let Some(ext) = known.into_iter().find(|v| ext.eq_ignore_ascii_case(v)) {
        return Some(ext);
    }
    let media = media.split(';').next()?.trim().to_ascii_lowercase();
    match media.as_str() {
        "text/rtf" | "application/rtf" => Some("rtf"),
        _ => known
            .into_iter()
            .find(|ext| mime_guess::from_ext(ext).iter_raw().any(|m| m == media)),
    }
}

pub(super) async fn convert(bytes: &[u8], extension: &str) -> Result<Vec<u8>, InferenceError> {
    use tokio::fs;
    let base = std::env::temp_dir().join(format!("galaris-office-{}", Uuid::new_v4()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&base)
        .map_err(|_| InferenceError::Storage)?;
    let dir = Workspace(base);
    let work = &dir.0;
    let profile = work.join("profile");
    fs::create_dir_all(profile.join("user"))
        .await
        .map_err(|_| InferenceError::Storage)?;
    fs::write(profile.join("user/registrymodifications.xcu"), PROFILE)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let source = work.join(format!("source.{extension}"));
    fs::write(&source, bytes)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let installation =
        url::Url::from_directory_path(&profile).map_err(|_| InferenceError::Storage)?;
    let mut command = crate::app::audio::codec_command(PROGRAM);
    command
        .current_dir(work)
        .env("HOME", work)
        .env("TMPDIR", work)
        .env("OSL_SOCKET_PATH", ".")
        .env("SAL_USE_VCLPLUGIN", "svp")
        .env("LANG", "C.UTF-8")
        .arg(format!("-env:UserInstallation={installation}"))
        .args([
            "--headless",
            "--nologo",
            "--nodefault",
            "--norestore",
            "--convert-to",
            "pdf",
            "--outdir",
        ])
        .arg(work)
        .arg(&source)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null());
    isolate(&mut command, work).map_err(|_| InferenceError::Storage)?;
    let mut status = command.status().await.map_err(|_| INVALID)?;
    // Direct invocation of soffice.bin may request a restart after first-run
    // profile initialization. No user operation has been published at this point.
    if status.code() == Some(81) {
        status = command.status().await.map_err(|_| INVALID)?;
    }
    if !status.success() {
        return Err(INVALID);
    }
    let mut out = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(work.join("source.pdf"))
        .await
        .map_err(|_| INVALID)?;
    let mut pdf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut out, &mut pdf)
        .await
        .map_err(|_| INVALID)?;
    if !pdf.starts_with(b"%PDF-") {
        return Err(INVALID);
    }
    Ok(pdf)
}

/// Give the converter its own workspace, runtime libraries and fonts. Do not
/// expose the file store or service credentials to linked Office resources.
/// Linux Landlock UAPI, including TCP bind/connect from ABI 4.
fn isolate(command: &mut tokio::process::Command, work: &Path) -> std::io::Result<()> {
    use std::{
        fs::OpenOptions,
        io,
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::fs::OpenOptionsExt,
        },
    };
    #[repr(C)]
    struct Ruleset {
        fs: u64,
        net: u64,
    }
    #[repr(C, packed)]
    struct PathRule {
        rights: u64,
        parent: i32,
    }
    const EXECUTE: u64 = 1;
    const WRITE: u64 = 1 << 1;
    const READ: u64 = 1 << 2;
    const LIST: u64 = 1 << 3;
    const FILE_OPS: u64 = (1 << 15) - 1;
    const TCP_OPS: u64 = (1 << 2) - 1;
    const PATH_BENEATH: libc::c_int = 1;
    let attr = Ruleset {
        fs: FILE_OPS,
        net: TCP_OPS,
    };
    // SAFETY: Linux copies the fixed-size UAPI structure during this call.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &attr,
            size_of::<Ruleset>(),
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call returned a new descriptor owned by this scope.
    let rules = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    let allow = |path: &Path, rights| -> io::Result<()> {
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH)
            .open(path)?;
        let rule = PathRule {
            rights,
            parent: handle.as_raw_fd(),
        };
        // SAFETY: both descriptors and the packed rule live through the syscall.
        let result = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                rules.as_raw_fd(),
                PATH_BENEATH,
                &rule,
                0,
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    };
    allow(work, FILE_OPS & !EXECUTE)?;
    allow(Path::new(PROGRAM), EXECUTE | READ)?;
    for interpreter in ["/lib64/ld-linux-x86-64.so.2", "/lib/ld-linux-aarch64.so.1"] {
        let path = Path::new(interpreter);
        if path.is_file() {
            allow(path, EXECUTE | READ)?;
        }
    }
    for directory in [
        "/usr/lib",
        "/usr/lib64",
        "/usr/share",
        "/etc/fonts",
        "/etc/libreoffice",
        "/var/cache/fontconfig",
    ] {
        let path = Path::new(directory);
        if path.is_dir() {
            allow(path, READ | LIST)?;
        }
    }
    for file in [
        "/etc/ld.so.cache",
        "/etc/localtime",
        "/dev/urandom",
        "/dev/random",
    ] {
        let path = Path::new(file);
        if path.exists() {
            allow(path, READ)?;
        }
    }
    allow(Path::new("/dev/null"), READ | WRITE)?;
    // LibreOffice checks whether its process can write to a shared system
    // directory before honoring OSL_SOCKET_PATH. Landlock controls creation,
    // but access(W_OK) alone does not see those restrictions. Report a failed
    // write probe to make the converter open its IPC socket in the private cwd.
    let load = |offset| libc::sock_filter {
        code: (libc::BPF_LD | libc::BPF_ABS | libc::BPF_W) as u16,
        jt: 0,
        jf: 0,
        k: offset,
    };
    let eq = |value, skip| libc::sock_filter {
        code: (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
        jt: 0,
        jf: skip,
        k: value,
    };
    let exit = |result| libc::sock_filter {
        code: libc::BPF_RET as u16,
        jt: 0,
        jf: 0,
        k: result,
    };
    #[cfg(target_arch = "x86_64")]
    let (access, mode_index) = (libc::SYS_access, 1);
    #[cfg(not(target_arch = "x86_64"))]
    let (access, mode_index) = (libc::SYS_faccessat, 2);
    let args = std::mem::offset_of!(libc::seccomp_data, args);
    let mut filter = [
        load(std::mem::offset_of!(libc::seccomp_data, nr) as u32),
        eq(access as u32, 3),
        load((args + mode_index * size_of::<u64>()) as u32),
        eq(libc::W_OK as u32, 1),
        exit(libc::SECCOMP_RET_ERRNO | libc::EACCES as u32),
        exit(libc::SECCOMP_RET_ALLOW),
    ];
    // SAFETY: no allocations or locks between fork and exec. The ruleset is
    // owned by the command and remains valid on a profile restart.
    unsafe {
        command.pre_exec(move || {
            let program = libc::sock_fprog {
                len: filter.len() as u16,
                filter: filter.as_mut_ptr(),
            };
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0) != 0
                || libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

#[tokio::test]
async fn office_export_converts_an_rtf_document_with_a_private_profile() {
    // The quick local test image omits LibreOffice. The regular backend test
    // image, like the distributed backend, includes the actual converters.
    if !Path::new(PROGRAM).is_file() {
        return;
    }
    let bytes = convert(br"{\rtf1\ansi Synthetic sample.}", "rtf")
        .await
        .unwrap();
    assert_eq!(crate::app::image::pdf::page_count(&bytes).await.unwrap(), 1);
}
