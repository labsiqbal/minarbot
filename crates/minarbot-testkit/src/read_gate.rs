//! `ReadGate`: holds short-lived processes the server starts, such as the
//! shared data worker, at their first read of standard input, so a test can
//! change state while one is between receiving its request and answering.
//!
//! [`ServerConfig::read_gate`](crate::server::ServerConfig::read_gate) starts
//! the server under a seccomp filter that reports every `read` of standard
//! input by the server and its children to the gate. While the gate is
//! armed, the first such read of each new process whose arguments include
//! the gate's marker waits until [`ReadGate::release`]; every other read goes
//! on at once. The server runs unchanged: nothing in it knows about the gate.

use crate::Result;
use std::{
    collections::HashSet,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    process::Command,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;

/// Holds processes whose arguments include a marker; cheap to clone.
#[derive(Clone)]
pub struct ReadGate {
    inner: Arc<Inner>,
}

struct Inner {
    marker: String,
    state: Mutex<State>,
    listener: Mutex<Option<Arc<OwnedFd>>>,
}

#[derive(Default)]
struct State {
    armed: bool,
    /// Processes held since the gate was last armed.
    started: usize,
    /// Processes already seen reading, held or not.
    seen: HashSet<u32>,
    /// Held reads, by notification ID.
    held: Vec<u64>,
}

impl std::fmt::Debug for ReadGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadGate")
            .field("marker", &self.inner.marker)
            .finish()
    }
}

impl ReadGate {
    /// A gate for processes with `marker` among their arguments, for example
    /// `--shared-data-worker`.
    pub fn new(marker: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                marker: marker.into(),
                state: Mutex::default(),
                listener: Mutex::default(),
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Holds each marked process that starts from now on.
    pub fn arm(&self) -> Result<()> {
        let mut state = self.state();
        state.armed = true;
        state.started = 0;
        Ok(())
    }

    /// Waits up to two seconds until `count` processes are held.
    pub async fn started(&self, count: usize) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while self.state().started < count {
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "the server did not start {count} {} processes",
                    self.inner.marker
                )
                .into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    /// Lets every held process go on, and stops holding new ones.
    pub fn release(&self) {
        let held = {
            let mut state = self.state();
            state.armed = false;
            std::mem::take(&mut state.held)
        };
        let listener = self
            .inner
            .listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(listener) = listener {
            for id in held {
                proceed(&listener, id);
            }
        }
    }

    /// Starts `command` under the filter. Pass the returned sockets to
    /// [`Self::attach`] once the command has started.
    pub(crate) fn prepare(&self, command: &mut Command) -> io::Result<[UnixStream; 2]> {
        let (parent, child) = UnixStream::pair()?;
        let filter = filter();
        let socket = child.as_raw_fd();
        // SAFETY: the hook runs between fork and exec, where the child's end
        // of the socket is still open; `install` only makes system calls.
        unsafe {
            command.pre_exec(move || install(&filter, socket));
        }
        Ok([parent, child])
    }

    /// Receives the started server's listener and serves its reads.
    pub(crate) fn attach(&self, [parent, child]: [UnixStream; 2]) -> io::Result<()> {
        drop(child);
        parent.set_read_timeout(Some(Duration::from_secs(10)))?;
        let listener = Arc::new(receive(&parent)?);
        *self
            .inner
            .listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&listener));
        let gate = Arc::downgrade(&self.inner);
        std::thread::Builder::new()
            .name("read-gate".into())
            .spawn(move || serve(&gate, &listener))?;
        Ok(())
    }
}

/// BPF: report `read(0, ...)` to the listener, allow everything else.
fn filter() -> Vec<libc::sock_filter> {
    let load = |offset| libc::sock_filter {
        code: (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
        jt: 0,
        jf: 0,
        k: offset,
    };
    // Equal: next instruction; otherwise skip `skip` instructions.
    let equal = |value, skip| libc::sock_filter {
        code: (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
        jt: 0,
        jf: skip,
        k: value,
    };
    let answer = |value| libc::sock_filter {
        code: (libc::BPF_RET | libc::BPF_K) as u16,
        jt: 0,
        jf: 0,
        k: value,
    };
    // Offsets in `seccomp_data`: nr 0, arch 4, the first argument's low word 16.
    vec![
        load(4),
        equal(ARCH, 5),
        load(0),
        equal(libc::SYS_read as u32, 3),
        load(16),
        equal(0, 1),
        answer(libc::SECCOMP_RET_USER_NOTIF),
        answer(libc::SECCOMP_RET_ALLOW),
    ]
}

/// In the started child: install the filter and send its listener home.
fn install(filter: &[libc::sock_filter], socket: RawFd) -> io::Result<()> {
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_ptr().cast_mut(),
    };
    // SAFETY: plain system calls on memory owned by this frame.
    unsafe {
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
            return Err(io::Error::last_os_error());
        }
        let listener = libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            libc::SECCOMP_FILTER_FLAG_NEW_LISTENER,
            &program as *const libc::sock_fprog,
        );
        if listener < 0 {
            return Err(io::Error::last_os_error());
        }
        let listener = listener as RawFd;
        let sent = send(socket, listener);
        libc::close(listener);
        sent
    }
}

/// Room for one `SCM_RIGHTS` message, aligned for `cmsghdr`.
#[repr(C, align(8))]
struct Control([u8; 64]);

fn message(byte: &mut u8, control: &mut Control, iov: &mut libc::iovec) -> libc::msghdr {
    *iov = libc::iovec {
        iov_base: (byte as *mut u8).cast(),
        iov_len: 1,
    };
    // SAFETY: `msghdr` is plain data; zero is a valid empty header.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = iov;
    message.msg_iovlen = 1;
    message.msg_control = control.0.as_mut_ptr().cast();
    // SAFETY: CMSG_SPACE only computes a size.
    message.msg_controllen = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) } as _;
    message
}

fn send(socket: RawFd, fd: RawFd) -> io::Result<()> {
    let (mut byte, mut control) = (0, Control([0; 64]));
    let mut iov = libc::iovec {
        iov_base: std::ptr::null_mut(),
        iov_len: 0,
    };
    let message = message(&mut byte, &mut control, &mut iov);
    // SAFETY: the header points into `control`, sized by CMSG_SPACE above.
    unsafe {
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<RawFd>(), fd);
        if libc::sendmsg(socket, &message, 0) != 1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn receive(socket: &UnixStream) -> io::Result<OwnedFd> {
    let (mut byte, mut control) = (0, Control([0; 64]));
    let mut iov = libc::iovec {
        iov_base: std::ptr::null_mut(),
        iov_len: 0,
    };
    let mut message = message(&mut byte, &mut control, &mut iov);
    // SAFETY: `message` points at buffers that outlive the call; the
    // descriptor is checked before it is owned.
    unsafe {
        if libc::recvmsg(socket.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC) != 1 {
            return Err(io::Error::last_os_error());
        }
        let header = libc::CMSG_FIRSTHDR(&message);
        if header.is_null()
            || (*header).cmsg_level != libc::SOL_SOCKET
            || (*header).cmsg_type != libc::SCM_RIGHTS
        {
            return Err(io::Error::other("the server sent no seccomp listener"));
        }
        let fd = std::ptr::read_unaligned(libc::CMSG_DATA(header).cast::<RawFd>());
        Ok(OwnedFd::from_raw_fd(fd))
    }
}

/// Lets a reported read go on.
fn proceed(listener: &OwnedFd, id: u64) {
    let response = libc::seccomp_notif_resp {
        id,
        val: 0,
        error: 0,
        flags: libc::SECCOMP_USER_NOTIF_FLAG_CONTINUE as u32,
    };
    // SAFETY: the response is plain data the kernel only reads. A process
    // that has exited makes this fail, which needs nothing more.
    unsafe {
        libc::ioctl(
            listener.as_raw_fd(),
            libc::SECCOMP_IOCTL_NOTIF_SEND,
            &response,
        );
    }
}

/// Answers reported reads until the gate is dropped or the server and its
/// children are gone.
fn serve(gate: &Weak<Inner>, listener: &OwnedFd) {
    loop {
        let Some(inner) = gate.upgrade() else {
            return;
        };
        let mut poll = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid `pollfd`.
        let ready = unsafe { libc::poll(&mut poll, 1, 100) };
        if ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return;
        }
        if ready <= 0 {
            continue;
        }
        if poll.revents & libc::POLLIN == 0 {
            return;
        }
        // SAFETY: the kernel requires a zeroed request and fills it in.
        let mut request: libc::seccomp_notif = unsafe { std::mem::zeroed() };
        // SAFETY: `request` is the size the ioctl expects.
        if unsafe {
            libc::ioctl(
                listener.as_raw_fd(),
                libc::SECCOMP_IOCTL_NOTIF_RECV,
                &mut request,
            )
        } != 0
        {
            continue;
        }
        let marked = std::fs::read(format!("/proc/{}/cmdline", request.pid)).is_ok_and(|line| {
            line.split(|&b| b == 0)
                .any(|argument| argument == inner.marker.as_bytes())
        });
        let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        let first = marked && state.seen.insert(request.pid);
        if first && state.armed {
            state.started += 1;
            state.held.push(request.id);
        } else {
            drop(state);
            proceed(listener, request.id);
        }
    }
}
