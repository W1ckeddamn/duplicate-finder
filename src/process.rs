//! Bounded external processes: no unbounded output or detached decoder trees.
use crate::job::ScanContext;
use std::io::{self, Read};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = 1024 * 1024;

#[cfg(windows)]
struct ProcessTree {
    _handle: std::os::windows::io::OwnedHandle,
}
#[cfg(windows)]
impl ProcessTree {
    fn attach(child: &Child) -> io::Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: null attributes/name request an unnamed job; successful handle
        // ownership is immediately transferred to OwnedHandle and closed once.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        // SAFETY: this Windows POD structure permits zero initialization.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY;
        info.JobMemoryLimit = 2 * 1024 * 1024 * 1024;
        // SAFETY: pointers/length refer to a live correctly typed structure and
        // both handles remain owned for the entire call.
        if unsafe {
            SetInformationJobObject(
                handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if unsafe { AssignProcessToJobObject(handle.as_raw_handle(), child.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { _handle: handle })
    }
}

#[cfg(windows)]
fn resume(child: &Child) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
        },
    };
    // SAFETY: snapshot of thread metadata; its handle is transferred to RAII.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: THREADENTRY32 is a POD; dwSize is required by the enumeration API.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    while found != 0 {
        if entry.th32OwnerProcessID == child.id() {
            // The newly-created process has not run any user code yet, so this
            // is its primary thread. Resume only after successful job assignment.
            let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let thread = unsafe { OwnedHandle::from_raw_handle(raw) };
            if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            return Ok(());
        }
        found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    Err(io::Error::other("Cannot find suspended decoder thread"))
}

struct Running {
    child: Child,
    #[cfg(windows)]
    tree: Option<ProcessTree>,
}
impl Running {
    fn stop_tree(&mut self) {
        #[cfg(windows)]
        {
            self.tree.take();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.stop_tree();
    }
}

fn drain(mut input: impl Read, overflow: Arc<AtomicBool>) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let available = OUTPUT_LIMIT - output.len();
        output.extend_from_slice(&buffer[..count.min(available)]);
        if count > available {
            overflow.store(true, Ordering::Relaxed);
        }
    }
    Ok(output)
}

pub fn run(
    command: &mut Command,
    ctx: &ScanContext<'_>,
    timeout: Duration,
) -> Result<Output, String> {
    ctx.check()?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        // Atomic containment: no descendant can escape before job assignment.
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let tree = match ProcessTree::attach(&child) {
        Ok(tree) => Some(tree),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Cannot contain decoder process: {error}"));
        }
    };
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let mut running = Running {
        child,
        #[cfg(windows)]
        tree,
    };
    #[cfg(windows)]
    resume(&running.child).map_err(|e| format!("Cannot resume contained decoder: {e}"))?;
    let overflow = Arc::new(AtomicBool::new(false));
    let first_flag = overflow.clone();
    let second_flag = overflow.clone();
    let first = std::thread::spawn(move || drain(stdout, first_flag));
    let second = std::thread::spawn(move || drain(stderr, second_flag));
    let started = Instant::now();
    let outcome = loop {
        if let Err(error) = ctx.check() {
            break Err(error);
        }
        if overflow.load(Ordering::Relaxed) {
            break Err("Decoder output limit exceeded (1 MiB per stream)".into());
        }
        if started.elapsed() >= timeout {
            break Err(format!(
                "Decoder timed out after {:.2} seconds",
                timeout.as_secs_f64()
            ));
        }
        match running.child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => break Err(error.to_string()),
        }
    };
    // Close the job even on normal exit: a descendant may still hold the pipes.
    running.stop_tree();
    let stdout = first
        .join()
        .map_err(|_| "stdout reader panicked")?
        .map_err(|e| e.to_string())?;
    let stderr = second
        .join()
        .map_err(|_| "stderr reader panicked")?
        .map_err(|e| e.to_string())?;
    let status = outcome?;
    ctx.check()?;
    if overflow.load(Ordering::Relaxed) {
        return Err("Decoder output limit exceeded (1 MiB per stream)".into());
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::{CANCELLED, CancelToken, ScanOptions};
    use std::io::Write;

    #[test]
    fn process_fixture() {
        let Ok(mode) = std::env::var("DUPLICATE_FINDER_PROCESS_FIXTURE") else {
            return;
        };
        match mode.as_str() {
            "ok" => {
                print!("fixture stdout");
                eprint!("fixture stderr");
            }
            "noise" => {
                for _ in 0..300 {
                    std::io::stderr().write_all(&[b'x'; 8192]).unwrap();
                }
            }
            "sleep" => {
                std::thread::sleep(Duration::from_secs(10));
            }
            "tree" => {
                let mut child = fixture("sleep").spawn().unwrap();
                std::fs::write(
                    std::env::var_os("DUPLICATE_FINDER_PID_FILE").unwrap(),
                    child.id().to_string(),
                )
                .unwrap();
                std::thread::sleep(Duration::from_secs(10));
                let _ = child.wait();
            }
            _ => panic!("unknown fixture"),
        }
    }

    fn fixture(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "process::tests::process_fixture", "--nocapture"])
            .env("DUPLICATE_FINDER_PROCESS_FIXTURE", mode);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        command
    }

    #[test]
    fn runner_captures_both_streams_and_enforces_output_limit() {
        let context = ScanContext::default();
        let output = run(&mut fixture("ok"), &context, Duration::from_secs(5)).unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("fixture stdout"));
        assert!(String::from_utf8_lossy(&output.stderr).contains("fixture stderr"));
        let error = run(&mut fixture("noise"), &context, Duration::from_secs(5)).unwrap_err();
        assert!(error.contains("output limit"), "{error}");
    }

    #[test]
    fn timeout_and_cancellation_stop_a_real_child_promptly() {
        let started = std::time::Instant::now();
        let error = run(
            &mut fixture("sleep"),
            &ScanContext::default(),
            Duration::from_millis(80),
        )
        .unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        let cancel = CancelToken::default();
        let clone = cancel.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            clone.cancel();
        });
        let context = ScanContext::new(ScanOptions::default(), cancel, &|_| {});
        let error = run(&mut fixture("sleep"), &context, Duration::from_secs(5)).unwrap_err();
        worker.join().unwrap();
        assert!(error.contains(CANCELLED), "{error}");
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[cfg(windows)]
    #[test]
    fn windows_job_terminates_descendants_that_inherit_output_handles() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("child.pid");
        let mut command = fixture("tree");
        command.env("DUPLICATE_FINDER_PID_FILE", &marker);
        let error = run(
            &mut command,
            &ScanContext::default(),
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        let pid = std::fs::read_to_string(marker)
            .unwrap()
            .parse::<u32>()
            .unwrap();
        // SAFETY: query-only access to the PID created by this test; handle is owned.
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !raw.is_null() {
            let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
            let mut code = 0;
            assert_ne!(
                unsafe { GetExitCodeProcess(handle.as_raw_handle(), &mut code) },
                0
            );
            assert_ne!(code, 259, "decoder descendant is still active");
        }
    }
}
