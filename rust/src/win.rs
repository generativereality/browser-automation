// Windows only: what Node and libuv gave the TS CLI there, on windows-sys.
//
//   * PipeStream / PipeListener — the broker's named pipe, both ends. Opened
//     OVERLAPPED: a synchronous pipe handle serialises its reads and writes, so a
//     reader thread blocked in ReadFile would stall every write on the same
//     connection. Each call waits on its own event instead, together with the
//     connection's cancel event, so hanging up wakes a blocked reader at once.
//   * spawn_with_devtools_pipe — Chrome with `--remote-debugging-pipe` reads
//     commands from CRT fd 3 and writes answers to fd 4. On Windows a child's CRT
//     fds come from STARTUPINFO's lpReserved2 table (the layout libuv writes for
//     Node's `stdio: [..., 'pipe', 'pipe']`): an int count, a flag byte per fd,
//     then a HANDLE per fd. std::process::Command cannot set it, so this is
//     CreateProcessW by hand.
//   * process checks without spawning tasklist/taskkill.

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenLogonSid, TokenUser, SECURITY_ATTRIBUTES, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::*;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last() -> io::Error {
    io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

struct Owned(HANDLE);
// The handle is only ever used through the API, which is thread-safe.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn event() -> io::Result<Owned> {
    let h = unsafe { CreateEventW(null(), 1, 0, null()) };
    if h.is_null() {
        return Err(last());
    }
    Ok(Owned(h))
}

// ── Who may open the pipe ──────────────────────────────────────────────────

/// What a client needs of the pipe: read, write, and nothing else. NOT
/// GENERIC_WRITE: on a pipe that includes FILE_APPEND_DATA, which is the right to
/// create another server instance of it (FILE_CREATE_PIPE_INSTANCE, same bit), and
/// so to answer other clients in the broker's place.
const CLIENT_ACCESS: u32 = (FILE_GENERIC_READ | FILE_GENERIC_WRITE) & !FILE_APPEND_DATA;

/// One variable-sized answer about this process's token, in a buffer aligned for it.
fn token_info(class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
    let mut t: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) } == 0 {
        return Err(last());
    }
    let t = Owned(t);
    let mut n = 0u32;
    unsafe { GetTokenInformation(t.0, class, null_mut(), 0, &mut n) };
    if n == 0 {
        return Err(last());
    }
    let mut buf = vec![0u64; (n as usize).div_ceil(8)];
    if unsafe { GetTokenInformation(t.0, class, buf.as_mut_ptr() as *mut c_void, n, &mut n) } == 0 {
        return Err(last());
    }
    Ok(buf)
}

fn sid_string(sid: *mut c_void) -> io::Result<String> {
    let mut p: *mut u16 = null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut p) } == 0 {
        return Err(last());
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) });
    unsafe { LocalFree(p as *mut c_void) };
    Ok(s)
}

fn user_sid() -> io::Result<String> {
    let buf = token_info(TokenUser)?;
    sid_string(unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid })
}

/// The SID of this Windows sign-in (S-1-5-5-x-y). None for a process that has none
/// (a service started as SYSTEM).
fn logon_sid() -> Option<String> {
    let buf = token_info(TokenLogonSid).ok()?;
    let g = buf.as_ptr() as *const TOKEN_GROUPS;
    unsafe {
        if (*g).GroupCount == 0 {
            return None;
        }
        sid_string((*g).Groups[0].Sid).ok()
    }
}

/// The pipe's access list, as SDDL: full control for this user, SYSTEM and
/// Administrators; read and write for this Windows sign-in; nothing for anyone else.
///
/// The sign-in's own line is there for sandboxed agents. Codex's `unelevated`
/// Windows sandbox runs commands with a restricted token, and Windows then checks
/// access twice: once for the user, once for the token's restricting SIDs, which
/// include the sign-in's but not the user's. With the default list (user, SYSTEM,
/// Administrators) such a command was refused (error 5) and could not reach the
/// browser at all (23 Dec 2026). Another sign-in, of this user or of anyone else, does
/// not match that line.
fn pipe_sddl(user: &str, logon: Option<&str>) -> String {
    let mut s = format!("D:P(A;;FA;;;{user})(A;;FA;;;SY)(A;;FA;;;BA)");
    if let Some(l) = logon {
        s.push_str(&format!("(A;;0x{CLIENT_ACCESS:x};;;{l})"));
    }
    s
}

/// A security descriptor made from SDDL; Windows allocates it, we free it.
struct Descriptor(*mut c_void);
unsafe impl Send for Descriptor {}
impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

impl Descriptor {
    fn new(sddl: &str) -> io::Result<Descriptor> {
        let mut sd: *mut c_void = null_mut();
        let w = wide(sddl);
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), SDDL_REVISION_1, &mut sd, null_mut()) } == 0 {
            return Err(last());
        }
        Ok(Descriptor(sd))
    }
    fn for_pipe() -> io::Result<Descriptor> {
        Descriptor::new(&pipe_sddl(&user_sid()?, logon_sid().as_deref()))
    }
}

// ── The named pipe ─────────────────────────────────────────────────────────

struct Inner {
    h: Owned,
    /// Set once by shutdown(): every wait, current and future, ends.
    cancel: Owned,
    server: bool,
}

/// One connection on a named pipe. Clones share it; the handle closes with the last.
#[derive(Clone)]
pub struct PipeStream(Arc<Inner>);

impl PipeStream {
    fn new(h: HANDLE, server: bool) -> io::Result<PipeStream> {
        let h = Owned(h);
        Ok(PipeStream(Arc::new(Inner { h, cancel: event()?, server })))
    }

    /// Open a client connection; waits for a free instance while all are busy.
    pub fn connect(name: &str) -> io::Result<PipeStream> {
        let w = wide(name);
        for _ in 0..30 {
            let h = unsafe { CreateFileW(w.as_ptr(), CLIENT_ACCESS, 0, null(), OPEN_EXISTING, FILE_FLAG_OVERLAPPED, null_mut()) };
            if h != INVALID_HANDLE_VALUE {
                return PipeStream::new(h, false);
            }
            let e = unsafe { GetLastError() };
            if e != ERROR_PIPE_BUSY {
                return Err(io::Error::from_raw_os_error(e as i32));
            }
            unsafe { WaitNamedPipeW(w.as_ptr(), 1000) };
        }
        Err(io::Error::from_raw_os_error(ERROR_PIPE_BUSY as i32))
    }

    fn h(&self) -> HANDLE {
        self.0.h.0
    }

    /// One overlapped ReadFile/WriteFile, waited for together with the cancel event.
    fn io(&self, read: bool, buf: *mut u8, len: usize) -> io::Result<usize> {
        let ev = event()?;
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = ev.0;
        let len = len.min(u32::MAX as usize) as u32;
        let started = unsafe {
            if read {
                ReadFile(self.h(), buf, len, null_mut(), &mut ov)
            } else {
                WriteFile(self.h(), buf, len, null_mut(), &mut ov)
            }
        };
        if started == 0 {
            let e = unsafe { GetLastError() };
            if e != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(e as i32));
            }
            let both = [ev.0, self.0.cancel.0];
            let w = unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) };
            if w != WAIT_OBJECT_0 {
                unsafe { CancelIoEx(self.h(), &ov) };
            }
        }
        let mut n = 0u32;
        // Waits for the operation to finish (or to finish being cancelled): `ov`
        // and `buf` must outlive it.
        if unsafe { GetOverlappedResult(self.h(), &ov, &mut n, 1) } == 0 {
            return Err(last());
        }
        Ok(n as usize)
    }

    fn map(read: bool, r: io::Result<usize>) -> io::Result<usize> {
        match r {
            Err(e) if read && closed_error(&e) => Ok(0),
            Err(e) if closed_error(&e) => Err(io::Error::new(io::ErrorKind::BrokenPipe, e)),
            r => r,
        }
    }

    /// Hang up. A server end lets the client read what was already written first
    /// (FlushFileBuffers), as `socket.end()` does, then disconnects; it never waits
    /// on that here.
    pub fn shutdown(&self) {
        unsafe { SetEvent(self.0.cancel.0) };
        unsafe { CancelIoEx(self.h(), null()) };
        if self.0.server {
            let me = self.clone();
            std::thread::spawn(move || unsafe {
                FlushFileBuffers(me.h());
                DisconnectNamedPipe(me.h());
            });
        }
    }

    /// Has the other end closed? (Checked without reading.)
    pub fn peer_gone(&self) -> bool {
        let mut avail = 0u32;
        if unsafe { PeekNamedPipe(self.h(), null_mut(), 0, null_mut(), &mut avail, null_mut()) } != 0 {
            return false;
        }
        closed_error(&last())
    }
}

fn closed_error(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error().map(|c| c as u32),
        Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA | ERROR_OPERATION_ABORTED | ERROR_INVALID_HANDLE)
    )
}

impl Read for &PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        PipeStream::map(true, self.io(true, buf.as_mut_ptr(), buf.len()))
    }
}
impl Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}
impl Write for &PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        PipeStream::map(false, self.io(false, buf.as_ptr() as *mut u8, buf.len()))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self).write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The server side: one instance per connection, and always one more listening.
pub struct PipeListener {
    name: Vec<u16>,
    /// Given to every instance, not only the first.
    access: Descriptor,
    next: Option<HANDLE>,
}
unsafe impl Send for PipeListener {}

fn instance(name: &[u16], access: &Descriptor, first: bool) -> io::Result<HANDLE> {
    let open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    // Who may open it: pipe_sddl(). The name is random and kept in a state file only
    // this user can read. Not inheritable: Chrome must not get a copy.
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: access.0,
        bInheritHandle: 0,
    };
    let h = unsafe { CreateNamedPipeW(name.as_ptr(), open, mode, PIPE_UNLIMITED_INSTANCES, 65536, 65536, 0, &sa) };
    if h == INVALID_HANDLE_VALUE {
        return Err(last());
    }
    Ok(h)
}

impl PipeListener {
    /// Create the pipe. Fails if the name exists already (FILE_FLAG_FIRST_PIPE_INSTANCE).
    pub fn bind(name: &str) -> io::Result<PipeListener> {
        let name = wide(name);
        let access = Descriptor::for_pipe()?;
        let h = instance(&name, &access, true)?;
        Ok(PipeListener { name, access, next: Some(h) })
    }

    pub fn accept(&mut self) -> io::Result<PipeStream> {
        let h = match self.next.take() {
            Some(h) => h,
            None => instance(&self.name, &self.access, false)?,
        };
        let ev = event()?;
        let connected = loop {
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = ev.0;
            if unsafe { ConnectNamedPipe(h, &mut ov) } != 0 {
                break true;
            }
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => break true,
                ERROR_IO_PENDING => {
                    let mut n = 0u32;
                    break unsafe { GetOverlappedResult(h, &ov, &mut n, 1) } != 0;
                }
                // The client came and hung up before we got here ("is anybody listening?"). Listen on
                // this same instance again: closing it, the only one, would take the name away, and
                // whoever asks next would be told that no browser runs.
                ERROR_NO_DATA if unsafe { DisconnectNamedPipe(h) } != 0 => continue,
                _ => break false,
            }
        };
        if !connected {
            let e = last();
            // The name stays there for the next client here too.
            self.next = instance(&self.name, &self.access, false).ok();
            unsafe { CloseHandle(h) };
            return Err(e);
        }
        // The next instance before this one is handed out, so a client never
        // finds the name missing between two connections.
        self.next = instance(&self.name, &self.access, false).ok();
        PipeStream::new(h, true)
    }
}

// ── Chrome on the DevTools pipe ────────────────────────────────────────────

pub struct Proc {
    h: Owned,
    pub pid: u32,
}

impl Proc {
    pub fn wait(&self) {
        unsafe { WaitForSingleObject(self.h.0, INFINITE) };
    }
}

fn inheritable_pipe() -> io::Result<(HANDLE, HANDLE)> {
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
    let (mut r, mut w) = (null_mut(), null_mut());
    if unsafe { CreatePipe(&mut r, &mut w, &sa, 0) } == 0 {
        return Err(last());
    }
    Ok((r, w))
}

/// Start `exe args…` with stdout/stderr to `log` and the DevTools pipe on fds 3/4.
/// Returns the process, our write end (Chrome's fd 3) and our read end (its fd 4).
pub fn spawn_with_devtools_pipe(exe: &str, args: &[String], log: &std::fs::File) -> io::Result<(Proc, std::fs::File, std::fs::File)> {
    let (c_read, p_write) = inheritable_pipe()?;
    let (p_read, c_write) = match inheritable_pipe() {
        Ok(p) => p,
        Err(e) => {
            unsafe {
                CloseHandle(c_read);
                CloseHandle(p_write);
            }
            return Err(e);
        }
    };
    let ours_in = Owned(p_write);
    let ours_out = Owned(p_read);
    let theirs_in = Owned(c_read);
    let theirs_out = Owned(c_write);
    // Our ends stay here: Chrome holding them would never see its pipe close.
    unsafe {
        SetHandleInformation(ours_in.0, HANDLE_FLAG_INHERIT, 0);
        SetHandleInformation(ours_out.0, HANDLE_FLAG_INHERIT, 0);
    }
    let me = unsafe { GetCurrentProcess() };
    let mut log_h: HANDLE = null_mut();
    if unsafe { DuplicateHandle(me, log.as_raw_handle() as HANDLE, me, &mut log_h, 0, 1, DUPLICATE_SAME_ACCESS) } == 0 {
        return Err(last());
    }
    let log_h = Owned(log_h);

    // The CRT's inherited-fd table: count, a flag byte per fd, a HANDLE per fd
    // (unaligned). FOPEN = 0x01, FPIPE = 0x08.
    let fds: [(u8, HANDLE); 5] =
        [(0, INVALID_HANDLE_VALUE), (0x01, log_h.0), (0x01, log_h.0), (0x09, theirs_in.0), (0x09, theirs_out.0)];
    let hsz = std::mem::size_of::<HANDLE>();
    let mut table: Vec<u8> = Vec::with_capacity(4 + fds.len() * (1 + hsz));
    table.extend_from_slice(&(fds.len() as i32).to_le_bytes());
    table.extend(fds.iter().map(|f| f.0));
    for f in &fds {
        table.extend_from_slice(&(f.1 as usize).to_le_bytes()[..hsz]);
    }

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = INVALID_HANDLE_VALUE;
    si.hStdOutput = log_h.0;
    si.hStdError = log_h.0;
    si.cbReserved2 = table.len() as u16;
    si.lpReserved2 = table.as_mut_ptr();

    let mut line = String::new();
    crate::util::push_win_arg(&mut line, exe);
    for a in args {
        crate::util::push_win_arg(&mut line, a);
    }
    let mut line_w = wide(&line);
    let exe_w = wide(exe);
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // Not CREATE_NO_WINDOW: this is the headed browser a person is meant to see.
    let ok = unsafe {
        CreateProcessW(exe_w.as_ptr(), line_w.as_mut_ptr(), null(), null(), 1, CREATE_UNICODE_ENVIRONMENT, null(), null(), &si, &mut pi)
    };
    if ok == 0 {
        return Err(last());
    }
    unsafe { CloseHandle(pi.hThread) };
    // theirs_in, theirs_out and log_h close here: Chrome has its own copies.
    let to_chrome = unsafe { std::fs::File::from_raw_handle(ours_in.0 as *mut c_void) };
    let from_chrome = unsafe { std::fs::File::from_raw_handle(ours_out.0 as *mut c_void) };
    std::mem::forget(ours_in);
    std::mem::forget(ours_out);
    Ok((Proc { h: Owned(pi.hProcess), pid: pi.dwProcessId }, to_chrome, from_chrome))
}

// ── Processes ──────────────────────────────────────────────────────────────

/// `process.kill(pid, 0)`: is it running? (A process we may not query still is.)
pub fn alive(pid: u32) -> bool {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
    }
    let h = Owned(h);
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(h.0, &mut code) != 0 && code == STILL_ACTIVE as u32 }
}

/// End a process, as Node's `process.kill` does on Windows (there are no signals).
pub fn terminate(pid: u32) -> bool {
    let h = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if h.is_null() {
        return false;
    }
    let h = Owned(h);
    unsafe { TerminateProcess(h.0, 1) != 0 }
}

/// Ctrl+C / Ctrl+Break / console close run `f` (the broker's SIGINT/SIGTERM).
pub fn on_console_stop(f: fn()) {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    static HANDLER: OnceLock<fn()> = OnceLock::new();
    unsafe extern "system" fn h(_ctrl: u32) -> BOOL {
        if let Some(f) = HANDLER.get() {
            f();
        }
        1
    }
    let _ = HANDLER.set(f);
    unsafe { SetConsoleCtrlHandler(Some(h), 1) };
}

/// Keep our own stdin/stdout/stderr out of every process we start. std's Command
/// (and CreateProcessW here) start children with bInheritHandles = TRUE, which hands
/// them EVERY inheritable handle we hold, not only the ones given as their stdio.
/// The caller's stdout is usually an inheritable pipe (PowerShell's `2>&1 |`,
/// Node's spawn), so the broker that `launch` leaves running held it open, and the
/// caller waited for an end of output that never came (seen on a clean Windows 11,
/// 16 Dec 2026). Command still passes a child our stdio when asked to: it makes its
/// own inheritable copy for that.
pub fn keep_std_handles_to_ourselves() {
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let h = unsafe { GetStdHandle(which) };
        if !h.is_null() && h != INVALID_HANDLE_VALUE {
            unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::{
        CreateRestrictedToken, ImpersonateLoggedOnUser, RevertToSelf, DISABLE_MAX_PRIVILEGE, SID_AND_ATTRIBUTES, TOKEN_ALL_ACCESS,
        WRITE_RESTRICTED,
    };

    fn token() -> Owned {
        let mut t: HANDLE = null_mut();
        assert_ne!(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut t) }, 0, "{}", last());
        Owned(t)
    }

    /// Run `f` as a sandboxed command of this sign-in would run: a write-restricted
    /// token whose one restricting SID is the sign-in's.
    fn sandboxed<T>(f: impl FnOnce() -> T) -> T {
        let buf = token_info(TokenLogonSid).expect("logon SID");
        let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_GROUPS)).Groups[0].Sid };
        let only = [SID_AND_ATTRIBUTES { Sid: sid, Attributes: 0 }];
        let mut r: HANDLE = null_mut();
        let ok = unsafe {
            CreateRestrictedToken(token().0, DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED, 0, null(), 0, null(), 1, only.as_ptr(), &mut r)
        };
        assert_ne!(ok, 0, "CreateRestrictedToken: {}", last());
        let r = Owned(r);
        assert_ne!(unsafe { ImpersonateLoggedOnUser(r.0) }, 0, "ImpersonateLoggedOnUser: {}", last());
        let out = f();
        assert_ne!(unsafe { RevertToSelf() }, 0);
        out
    }

    fn name(what: &str) -> String {
        format!(r"\\.\pipe\browser-automation-test-{what}-{}", std::process::id())
    }

    /// "Is anybody listening?" connects and hangs up, often before the broker has accepted. The name must
    /// stay there for the next one: three sessions starting Chrome at once ask just then.
    #[test]
    fn a_client_that_hangs_up_at_once_leaves_the_pipe_open() {
        let n = name("hangup");
        let mut l = PipeListener::bind(&n).expect("bind");
        drop(PipeStream::connect(&n).expect("first client"));
        let server = std::thread::spawn(move || loop {
            // The broker's own loop.
            let Ok(mut s) = l.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            };
            let mut b = [0u8; 5];
            if s.read_exact(&mut b).is_ok() {
                let _ = s.write_all(&b);
                let _ = s.read(&mut b);
                return;
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(15));
        let mut c = PipeStream::connect(&n).expect("the pipe was gone for the next client");
        c.write_all(b"hello").unwrap();
        let mut b = [0u8; 5];
        c.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"hello");
        drop(c);
        server.join().unwrap();
    }

    /// Answers `n` connections with the line each sent.
    fn echo(mut l: PipeListener, n: usize) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            for _ in 0..n {
                let mut s = l.accept().expect("accept");
                let mut b = [0u8; 5];
                s.read_exact(&mut b).expect("server read");
                s.write_all(&b).expect("server write");
                // Until the client has read it and hung up.
                let _ = s.read(&mut b);
            }
        })
    }

    #[test]
    fn a_sandboxed_command_reaches_every_instance() {
        let n = name("sandbox");
        let t = echo(PipeListener::bind(&n).expect("bind"), 3);
        for i in 0..3 {
            let mut c = sandboxed(|| PipeStream::connect(&n)).unwrap_or_else(|e| panic!("connection {i}: {e}"));
            c.write_all(b"hello").expect("client write");
            let mut b = [0u8; 5];
            c.read_exact(&mut b).expect("client read");
            assert_eq!(&b, b"hello");
        }
        t.join().unwrap();
    }

    /// The control: what the default list did. If this connects, `sandboxed` proves nothing.
    #[test]
    fn without_the_sign_ins_line_it_is_refused() {
        let n = wide(&name("control"));
        let sd = Descriptor::new(&pipe_sddl(&user_sid().unwrap(), None)).unwrap();
        let _h = Owned(instance(&n, &sd, true).expect("instance"));
        let e = sandboxed(|| PipeStream::connect(&name("control"))).err().expect("it connected");
        assert_eq!(e.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32), "{e}");
    }

    #[test]
    fn a_sandboxed_command_cannot_serve_the_pipe() {
        let n = name("squat");
        let l = PipeListener::bind(&n).expect("bind");
        let e = sandboxed(|| instance(&l.name, &l.access, false)).err().expect("it made an instance");
        assert_eq!(e.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32), "{e}");
    }

    #[test]
    fn nobody_else_is_on_the_list() {
        assert_eq!(
            pipe_sddl("S-1-5-21-1", Some("S-1-5-5-0-9")),
            "D:P(A;;FA;;;S-1-5-21-1)(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x12019b;;;S-1-5-5-0-9)"
        );
        assert!(user_sid().unwrap().starts_with("S-1-5-21-"));
        assert!(logon_sid().unwrap().starts_with("S-1-5-5-"));
    }
}
