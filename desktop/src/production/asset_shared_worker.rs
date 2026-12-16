//! Budget for this verifier only. Poll the owned child's peak/current working
//! set and bound its I/O without retaining arbitrary output.
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

type R<T> = Result<T, &'static str>;
const POLL: Duration = Duration::from_millis(25);

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub timeout: Duration,
    pub working_set: u64,
    pub output: u64,
}

#[derive(Default)]
struct Meter {
    read: AtomicU64,
    failed: AtomicBool,
    stopped: AtomicBool,
}

impl Meter {
    fn check(&self, limit: u64) -> R<()> {
        if self.read.load(Relaxed) > limit {
            Err("Blender exceeded its bounded output allowance.")
        } else if self.failed.load(Relaxed) {
            Err("Cannot drain the Blender verifier output.")
        } else {
            Ok(())
        }
    }
}

fn drain(
    mut input: impl Read + Send + 'static,
    meter: Arc<Meter>,
    limit: u64,
    keep_prefix: bool,
) -> R<JoinHandle<Vec<u8>>> {
    thread::Builder::new()
        .name("shared-verifier-output".into())
        .spawn(move || {
            const PREFIX: usize = 4096;
            let mut prefix: Vec<u8> = Vec::new();
            let mut bytes = [0u8; 8192];
            while !meter.stopped.load(Relaxed) && meter.read.load(Relaxed) <= limit {
                match input.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(n) => {
                        if meter
                            .read
                            .fetch_add(n as u64, Relaxed)
                            .saturating_add(n as u64)
                            > limit
                        {
                            break;
                        }
                        if keep_prefix {
                            prefix.extend(&bytes[..n.min(PREFIX - prefix.len())]);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => {
                        meter.failed.store(true, Relaxed);
                        break;
                    }
                }
            }
            prefix
        })
        .map_err(|_| "Cannot start the Blender verifier output reader.")
}

struct OwnedChild {
    process: Child,
    reaped: bool,
}

struct Completion {
    success: bool,
    measured: bool,
}

impl OwnedChild {
    #[cfg(target_os = "linux")]
    fn wait_linux(&mut self, flags: libc::c_int, limit: u64) -> R<Option<Completion>> {
        use std::os::unix::process::ExitStatusExt;
        let pid = libc::pid_t::try_from(self.process.id())
            .map_err(|_| "Cannot observe the owned Blender verifier.")?;
        let mut status = 0;
        // SAFETY: rusage is a C record of integers/timevals, with a writable
        // destination for the exact wait4 child. Never call std wait/try_wait
        // on this Linux Child; only this observer may reap it.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        match unsafe { libc::wait4(pid, &mut status, flags, &mut usage) } {
            0 => return Ok(None),
            completed if completed == pid => self.reaped = true,
            _ => {
                return match std::io::Error::last_os_error().raw_os_error() {
                    // Return to our bounded outer poll (or finite cleanup).
                    Some(libc::EINTR) => Ok(None),
                    Some(libc::ECHILD) => {
                        // No ownership remains to safely signal this numeric PID.
                        self.reaped = true;
                        Err("Lost the owned Blender verifier process.")
                    }
                    _ => Err("Cannot observe the owned Blender verifier."),
                };
            }
        }
        // Linux wait4 reports the actual peak in KiB even when an exited
        // child no longer has VmRSS/VmHWM in /proc. Do not accept unknown zero.
        let peak = u64::try_from(usage.ru_maxrss)
            .ok()
            .filter(|peak| *peak != 0)
            .and_then(|peak| peak.checked_mul(1024))
            .ok_or("Could not measure the completed Blender working-set budget.")?;
        if peak > limit {
            return Err("Blender exceeded the shared verification working-set limit.");
        }
        Ok(Some(Completion {
            success: std::process::ExitStatus::from_raw(status).success(),
            measured: true,
        }))
    }

    #[cfg(target_os = "linux")]
    fn completed(&mut self, limit: u64) -> R<Option<Completion>> {
        self.wait_linux(libc::WNOHANG, limit)
    }

    #[cfg(not(target_os = "linux"))]
    fn completed(&mut self, _limit: u64) -> R<Option<Completion>> {
        let status = self
            .process
            .try_wait()
            .map_err(|_| "Cannot observe Blender verifier.")?;
        Ok(status.map(|status| {
            self.reaped = true;
            Completion {
                success: status.success(),
                measured: false,
            }
        }))
    }

    fn terminate(&mut self) {
        if self.reaped {
            return;
        }
        let _ = self.process.kill();
        #[cfg(target_os = "linux")]
        for _ in 0..8 {
            if self.reaped || self.wait_linux(0, u64::MAX).is_err() {
                break;
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.reaped = self.process.wait().is_ok();
        }
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(target_os = "linux")]
fn nonblocking(pipe: &impl std::os::fd::AsRawFd) -> R<()> {
    let fd = pipe.as_raw_fd();
    // SAFETY: these flags apply to this owned parent-side pipe, not its
    // child's write descriptor. The reader may stop even if EOF is delayed.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err("Cannot bound the Blender verifier output reader.");
    }
    Ok(())
}

#[derive(Default)]
struct Outputs {
    meter: Arc<Meter>,
    stdout: Option<JoinHandle<Vec<u8>>>,
    stderr: Option<JoinHandle<Vec<u8>>>,
}

impl Outputs {
    fn start(child: &mut Child, limit: u64) -> R<Self> {
        let stdout = child.stdout.take().ok_or("Cannot read Blender stdout.")?;
        let stderr = child.stderr.take().ok_or("Cannot read Blender stderr.")?;
        #[cfg(target_os = "linux")]
        {
            nonblocking(&stdout)?;
            nonblocking(&stderr)?;
        }
        let mut output = Self::default();
        output.stdout = Some(drain(stdout, output.meter.clone(), limit, true)?);
        output.stderr = Some(drain(stderr, output.meter.clone(), limit, false)?);
        Ok(output)
    }

    fn open(&self) -> bool {
        [&self.stdout, &self.stderr]
            .into_iter()
            .flatten()
            .any(|thread| !thread.is_finished())
    }

    fn finish(&mut self) -> R<Vec<u8>> {
        let prefix = self
            .stdout
            .take()
            .ok_or("Cannot find Blender stdout.")?
            .join()
            .map_err(|_| "Cannot finish Blender stdout.")?;
        self.stderr
            .take()
            .ok_or("Cannot find Blender stderr.")?
            .join()
            .map_err(|_| "Cannot finish Blender stderr.")?;
        Ok(prefix)
    }
}

impl Drop for Outputs {
    fn drop(&mut self) {
        self.meter.stopped.store(true, Relaxed);
        // Linux readers never block on an inherited pipe. Other platforms'
        // readers normally hit EOF when the owned direct child is killed;
        // do not let a held descriptor block worker shutdown indefinitely.
        for thread in [self.stdout.take(), self.stderr.take()]
            .into_iter()
            .flatten()
        {
            if cfg!(target_os = "linux") || thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

pub(super) fn run(command: &mut Command, limits: Limits) -> R<Vec<u8>> {
    self_working_set()?;
    let start = Instant::now();
    let process = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Could not start Blender 5.3 for shared model verification.")?;
    let mut child = OwnedChild {
        process,
        reaped: false,
    };
    let mut output = Outputs::start(&mut child.process, limits.output)?;
    let result = supervise(&mut child, &mut output, limits, start);
    if result.is_err() {
        child.terminate();
    }
    result
}

fn supervise(
    child: &mut OwnedChild,
    output: &mut Outputs,
    limits: Limits,
    start: Instant,
) -> R<Vec<u8>> {
    let deadline = || start.elapsed() >= limits.timeout;
    let mut sampled = false;
    #[cfg(target_os = "linux")]
    let mut incomplete_since: Option<Instant> = None;
    let exit = loop {
        output.meter.check(limits.output)?;
        if deadline() {
            return Err("Blender exceeded the shared verification time limit.");
        }
        if let Some(status) = child.completed(limits.working_set)? {
            break status;
        }
        match child_working_set(&child.process) {
            Ok(peak) if peak <= limits.working_set => {
                sampled = true;
                #[cfg(target_os = "linux")]
                {
                    incomplete_since = None;
                }
            }
            Ok(_) => return Err("Blender exceeded the shared verification working-set limit."),
            Err(failure) => {
                if let Some(status) = child.completed(limits.working_set)? {
                    break status;
                }
                // Linux may tear down the address space before wait4 reports
                // the exit. Allow a short retry, but no unmeasured success.
                #[cfg(target_os = "linux")]
                let retry = incomplete_since.get_or_insert_with(Instant::now).elapsed() < POLL * 3;
                #[cfg(not(target_os = "linux"))]
                let retry = false;
                if !retry {
                    return Err(failure);
                }
            }
        }
        thread::sleep(POLL.min(limits.timeout.saturating_sub(start.elapsed())));
    };

    // Drain bounded pipes through EOF but never wait indefinitely on a
    // descriptor inherited by a different process.
    let drain_start = Instant::now();
    while output.open() {
        output.meter.check(limits.output)?;
        if deadline() || drain_start.elapsed() >= Duration::from_secs(1) {
            return Err("Blender verifier output did not close in time.");
        }
        thread::sleep(POLL);
    }
    let prefix = output.finish()?;
    output.meter.check(limits.output)?;
    if deadline() {
        return Err("Blender exceeded the shared verification time limit.");
    }
    if !sampled && !exit.measured {
        return Err("Could not verify the Blender working-set budget.");
    }
    if !exit.success {
        return Err("Blender did not complete shared model verification.");
    }
    Ok(prefix)
}

#[cfg(target_os = "linux")]
fn working_set(pid: u32) -> R<u64> {
    use std::fs::File;
    let mut status = String::new();
    File::open(format!("/proc/{pid}/status"))
        .and_then(|f| f.take(64 * 1024).read_to_string(&mut status))
        .map_err(|_| "Cannot measure the Blender working-set budget.")?;
    let kb = |key: &str| {
        let mut line = status
            .lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_whitespace();
        let value = line.next()?.parse::<u64>().ok()?.checked_mul(1024)?;
        (line.next() == Some("kB") && line.next().is_none()).then_some(value)
    };
    kb("VmRSS:")
        .zip(kb("VmHWM:"))
        .map(|(resident, peak)| resident.max(peak))
        .ok_or("Cannot measure the Blender working-set budget.")
}

#[cfg(target_os = "windows")]
mod win {
    use super::{Child, R};
    use std::{ffi::c_void, os::windows::io::AsRawHandle};

    // Win32 PROCESS_MEMORY_COUNTERS and K32GetProcessMemoryInfo (Kernel32).
    // HANDLE already belongs to this Child; don't open an independently
    // selected PID or close the borrowed handle.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        peak_paged_pool: usize,
        paged_pool: usize,
        peak_nonpaged_pool: usize,
        nonpaged_pool: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, size: u32)
        -> i32;
        fn GetCurrentProcess() -> *mut c_void;
    }

    fn working_set(process: *mut c_void) -> R<u64> {
        let size = std::mem::size_of::<Counters>() as u32;
        let mut counters = Counters {
            size,
            ..Default::default()
        };
        // SAFETY: owned live process handle or current process pseudohandle,
        // writable C-layout output, and exact documented byte size.
        let ok = unsafe { K32GetProcessMemoryInfo(process, &mut counters, size) };
        if ok == 0 {
            return Err("Cannot measure the Blender working-set budget.");
        }
        Ok(counters.working_set.max(counters.peak_working_set) as u64)
    }

    pub(super) fn child(child: &Child) -> R<u64> {
        working_set(child.as_raw_handle())
    }

    pub(super) fn current() -> R<u64> {
        // SAFETY: no arguments; returns this process's borrowed pseudohandle.
        working_set(unsafe { GetCurrentProcess() })
    }
}

#[cfg(target_os = "linux")]
fn child_working_set(child: &Child) -> R<u64> {
    working_set(child.id())
}
#[cfg(target_os = "linux")]
fn self_working_set() -> R<u64> {
    working_set(std::process::id())
}
#[cfg(target_os = "windows")]
fn child_working_set(child: &Child) -> R<u64> {
    win::child(child)
}
#[cfg(target_os = "windows")]
fn self_working_set() -> R<u64> {
    win::current()
}
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn self_working_set() -> R<u64> {
    Err("This platform cannot enforce the Blender working-set budget.")
}
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn child_working_set(_child: &Child) -> R<u64> {
    self_working_set()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    const LIMIT: Limits = Limits {
        timeout: Duration::from_secs(4),
        working_set: 128 * 1024 * 1024,
        output: 16 * 1024,
    };

    fn with_child(script: &str, limits: Limits) -> R<Vec<u8>> {
        let scratch = tempfile::tempdir().unwrap();
        let code = format!(
            "import os, time; from pathlib import Path; Path('pid').write_text(str(os.getpid()))\n{script}"
        );
        let result = run(
            Command::new("python3")
                .current_dir(scratch.path())
                .args(["-c", &code]),
            limits,
        );
        let pid = fs::read_to_string(scratch.path().join("pid")).unwrap();
        assert!(pid.parse::<u32>().is_ok());
        assert!(
            !Path::new("/proc").join(pid).exists(),
            "test child was not reaped"
        );
        result
    }

    fn already_exited(script: &str, limits: Limits) -> R<Vec<u8>> {
        let process = Command::new("python3")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut child = OwnedChild {
            process,
            reaped: false,
        };
        let pid = child.process.id();
        let status = format!("/proc/{pid}/status");
        let start = Instant::now();
        loop {
            let state = fs::read_to_string(&status).unwrap();
            if state.lines().any(|line| line.starts_with("State:\tZ")) {
                // Recreate the race deterministically: process accepted
                // ownership, but its live RSS can no longer be read.
                assert!(working_set(pid).is_err());
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(5));
        }
        let mut output = Outputs::start(&mut child.process, limits.output).unwrap();
        let answer = supervise(&mut child, &mut output, limits, Instant::now());
        assert!(child.reaped && !Path::new("/proc").join(pid.to_string()).exists());
        answer
    }

    #[test]
    fn shared_worker_uses_the_final_peak_when_fast_exit_lost_the_live_memory_fields() {
        let text = already_exited("import os; os.write(1, b'finished')", LIMIT).unwrap();
        assert_eq!(&text, b"finished");
    }

    #[test]
    fn shared_worker_refuses_a_final_peak_that_a_live_poll_could_miss() {
        let answer = already_exited(
            "block=bytearray(72*1024*1024)\nfor i in range(0,len(block),4096): block[i]=1",
            Limits {
                working_set: 32 * 1024 * 1024,
                ..LIMIT
            },
        );
        assert_eq!(
            answer.unwrap_err(),
            "Blender exceeded the shared verification working-set limit."
        );
    }

    #[test]
    fn shared_worker_cancels_a_nonblocking_pipe_without_waiting_for_eof() {
        struct OpenPipe;
        impl Read for OpenPipe {
            fn read(&mut self, _bytes: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::WouldBlock.into())
            }
        }
        let meter = Arc::new(Meter::default());
        let reader = drain(OpenPipe, meter.clone(), LIMIT.output, false).unwrap();
        meter.stopped.store(true, Relaxed);
        assert!(reader.join().unwrap().is_empty());
    }

    #[test]
    fn shared_worker_keeps_only_a_small_prefix_under_combined_output_limit() {
        let prefix = with_child(
            "os.write(1, b'A'*5000); os.write(2, b'B'*5000); time.sleep(.15)",
            LIMIT,
        )
        .unwrap();
        assert_eq!(prefix, vec![b'A'; 4096]);
    }

    #[test]
    fn shared_worker_kills_and_reaps_on_combined_noisy_output() {
        let result = with_child(
            "while True:\n os.write(1, b'A'*4096)\n os.write(2, b'B'*4096)",
            LIMIT,
        );
        assert_eq!(
            result.unwrap_err(),
            "Blender exceeded its bounded output allowance."
        );
    }

    #[test]
    fn shared_worker_kills_and_reaps_on_lowered_working_set_budget() {
        let result = with_child(
            "time.sleep(.1)\nblock = bytearray(64*1024*1024)\nfor i in range(0, len(block), 4096): block[i] = 1\ntime.sleep(10)",
            Limits {
                working_set: 32 * 1024 * 1024,
                ..LIMIT
            },
        );
        assert_eq!(
            result.unwrap_err(),
            "Blender exceeded the shared verification working-set limit."
        );
    }

    #[test]
    fn shared_worker_kills_and_reaps_on_lowered_deadline() {
        let result = with_child(
            "time.sleep(10)",
            Limits {
                timeout: Duration::from_millis(800),
                ..LIMIT
            },
        );
        assert_eq!(
            result.unwrap_err(),
            "Blender exceeded the shared verification time limit."
        );
    }
}
