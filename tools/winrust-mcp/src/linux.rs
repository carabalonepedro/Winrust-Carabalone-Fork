//! Linux side of the policy (WSL or a plain Linux machine), and the kernel sandbox the process enters at start.
//! The Windows drives (/mnt/c ...) are refused here: the Windows build serves those, with the Windows rules.
use crate::{
    policy::Policy,
    session::{Ask, Session},
};
use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus, Scope,
};
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, BufRead, BufReader, PipeReader, PipeWriter, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    process::{ChildStdin, ChildStdout, Command, Stdio},
};

/// Top folders that belong to the system, hold other file systems, or are shared by every user.
const SYSTEM: &[&str] = &[
    "bin", "boot", "dev", "etc", "init", "lib", "lib32", "lib64", "libx32", "media", "mnt", "proc", "root", "run",
    "sbin", "snap", "sys", "tmp", "usr", "var",
];

pub fn fold(s: &str) -> String {
    s.to_string()
}

pub fn too_wide(n: &[String]) -> bool {
    SYSTEM.contains(&n[0].as_str()) || n[0] == "home" && n.len() < 3
}

pub fn well_formed(p: &str) -> Result<(), String> {
    if !p.starts_with('/') || p.starts_with("//") {
        return Err("only absolute paths like /home/me/project are accepted".into());
    }
    if p.chars().any(char::is_control) {
        return Err("the path has characters that are not allowed".into());
    }
    Ok(())
}

pub fn canonical(p: &Path) -> Option<PathBuf> {
    fs::canonicalize(p).ok()
}

/// Nothing mounted inside a root is followed: not a Windows drive, not /proc, not a network share.
pub fn same_volume(p: &Path, root: &Path) -> bool {
    matches!((p.symlink_metadata(), root.symlink_metadata()), (Ok(a), Ok(b)) if a.dev() == b.dev())
}

/// O_NONBLOCK: a named pipe must not hang the server.
pub fn open(p: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC).open(p)
}

pub fn opened_path(f: &File) -> Option<PathBuf> {
    fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd())).ok()
}

pub fn links(f: &File) -> Option<u64> {
    f.metadata().ok().map(|m| m.nlink())
}

pub fn cloud_only(_: &Metadata) -> bool {
    false
}

pub fn is_link(m: &Metadata) -> bool {
    m.file_type().is_symlink()
}

/// The kernel's limits can only be tightened, never widened. So the files are read by a confined child process, and after the
/// user's yes a new child with one more folder takes its place. This process only passes messages on: it never opens what the
/// assistant names (it checks a requested folder's path), and has given up the network, starting programs and writing files.
pub fn run(mut s: Session) -> Result<(), String> {
    no_writing().map_err(|e| format!("Landlock: {e}"))?;
    seccomp().map_err(|e| format!("seccomp: {e}"))?;
    let mut worker = Some(Worker::start(&mut s)?);
    eprintln!("winrust-mcp: {STATE}");
    crate::serve(&mut io::stdin().lock(), &mut io::stdout().lock(), |m| {
        if s.poll() {
            worker = None; // before the fork: a child that inherited its pipe would keep the old one alive for ever
            worker = Some(Worker::start(&mut s).map_err(io::Error::other)?);
        }
        if let Some(reply) = crate::access_request(&mut s, &m) {
            return Ok(Some(reply));
        }
        if m.get("id").is_none() { Ok(None) } else { worker.as_mut().unwrap().answer(&m).map(Some) }
    })
    .map_err(|e| e.to_string())
}

/// The Windows build, which shows the window: there is none to show from here.
struct Approver(ChildStdin, BufReader<ChildStdout>);

impl Ask for Approver {
    fn ask(&mut self, folder: &Path, reason: &str) {
        let _ = writeln!(self.0, "{}", serde_json::json!({"folder": folder, "reason": reason})); // if it is gone, `answer` says no
    }
    fn answer(&mut self) -> Option<bool> {
        let mut p = libc::pollfd { fd: self.1.get_ref().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, 0) } <= 0 {
            return None;
        }
        let mut line = String::new();
        Some(self.1.read_line(&mut line).is_ok() && line.trim() == "yes")
    }
}

pub fn asker(exe: Option<&str>) -> Result<Option<Box<dyn Ask>>, String> {
    let Some(exe) = exe else { return Ok(None) };
    if !exe.starts_with('/') {
        return Err("--approver needs an absolute path".into());
    }
    let mut c = Command::new(exe)
        .arg("--approver-service")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("--approver {exe}: {e}"))?;
    Ok(Some(Box::new(Approver(c.stdin.take().unwrap(), BufReader::new(c.stdout.take().unwrap())))))
}

pub fn index(_: &Path, _: &str) -> Option<Vec<PathBuf>> {
    None // WinRust's index covers NTFS drives only
}

struct Worker {
    to: Option<PipeWriter>,
    from: BufReader<PipeReader>,
    pid: i32,
}

impl Worker {
    /// In the child this never returns. There is one thread only, so a plain fork is safe.
    fn start(s: &mut Session) -> Result<Worker, String> {
        let pipes = || -> io::Result<_> { Ok((io::pipe()?, io::pipe()?)) };
        let ((child_in, to), (from, mut child_out)) = pipes().map_err(|e| e.to_string())?;
        match unsafe { libc::fork() } {
            -1 => Err(format!("fork: {}", io::Error::last_os_error())),
            0 => {
                drop((to, from));
                let p = s.take_policy(); // and closes the way to the approver
                unsafe { (libc::close(0), libc::close(1)) }; // the client's connection belongs to the parent
                let r = confined(&p, &mut BufReader::new(child_in), &mut child_out);
                if let Err(e) = &r {
                    eprintln!("winrust-mcp: {e}");
                }
                unsafe { libc::_exit(r.is_err() as i32) }
            }
            pid => Ok(Worker { to: Some(to), from: BufReader::new(from), pid }),
        }
    }

    fn answer(&mut self, m: &serde_json::Value) -> io::Result<serde_json::Value> {
        let to = self.to.as_mut().unwrap();
        writeln!(to, "{m}")?;
        let mut line = String::new();
        self.from.read_line(&mut line)?;
        serde_json::from_str(&line).map_err(|_| io::Error::other("the confined process ended"))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.to = None; // end of input: the child leaves
        unsafe { libc::waitpid(self.pid, std::ptr::null_mut(), 0) };
    }
}

fn confined(p: &Policy, r: &mut impl BufRead, w: &mut impl Write) -> Result<(), String> {
    let state = lock_down(p.roots())?;
    crate::serve(r, w, |m| Ok(crate::answer(p, &state, &m))).map_err(|e| e.to_string())
}

const STATE: &str = "Linux: the kernel limits the reading process to the roots; sockets, starting programs and writing files are blocked";

/// Enforced by the kernel from here on, whatever this program does: files can only be read and only under the roots (Landlock),
/// and there are no sockets, no new programs and no tracing of other processes (seccomp). Without it the server does not start.
pub fn lock_down(roots: &[PathBuf]) -> Result<String, String> {
    landlock(roots).map_err(|e| format!("Landlock: {e}"))?;
    seccomp().map_err(|e| format!("seccomp: {e}"))?;
    Ok(STATE.into())
}

/// For the process that passes messages on: reading paths stays possible, changing or running any file does not.
fn no_writing() -> Result<(), Box<dyn std::error::Error>> {
    let set = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_write(ABI::V3) | AccessFs::Execute)?
        .create()?;
    if set.restrict_self()?.ruleset == RulesetStatus::NotEnforced {
        return Err("this kernel does not enforce it".into());
    }
    Ok(())
}

fn landlock(roots: &[PathBuf]) -> Result<(), Box<dyn std::error::Error>> {
    let mut set = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V3))? // kernel 6.2
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessNet::from_all(ABI::V4))?
        .scope(Scope::from_all(ABI::V6))?
        .create()?;
    for r in roots {
        let Ok(fd) = PathFd::new(r) else { continue }; // deleted or renamed since: nothing to allow, and no reason to end
        set = set.add_rule(PathBeneath::new(fd, AccessFs::ReadFile | AccessFs::ReadDir))?;
    }
    if set.restrict_self()?.ruleset == RulesetStatus::NotEnforced {
        return Err("this kernel does not enforce it".into());
    }
    Ok(())
}

fn seccomp() -> Result<(), Box<dyn std::error::Error>> {
    let calls = [
        // network; io_uring would open sockets behind the filter's back
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_listen,
        libc::SYS_accept,
        libc::SYS_accept4,
        libc::SYS_sendto,
        libc::SYS_sendmsg,
        libc::SYS_sendmmsg,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        // programs and other processes
        libc::SYS_execve,
        libc::SYS_execveat,
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_pidfd_getfd,
        libc::SYS_kill,
        // the system, and file attributes (which Landlock does not cover)
        libc::SYS_bpf,
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_fchmod,
        libc::SYS_fchmodat,
        libc::SYS_fchown,
        libc::SYS_fchownat,
        libc::SYS_utimensat,
        libc::SYS_setxattr,
        libc::SYS_lsetxattr,
        libc::SYS_fsetxattr,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_chmod,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_chown,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_lchown,
    ];
    let rules: BTreeMap<_, _> = calls.into_iter().map(|c| (c, vec![])).collect();
    let f: BpfProgram = SeccompFilter::new(
        rules,
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM as u32),
        std::env::consts::ARCH.try_into()?,
    )?
    .try_into()?;
    seccompiler::apply_filter_all_threads(&f)?;
    Ok(())
}
