//! Finding and running the bundled helper programs (adb, libimobiledevice).

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Finds `name` (without `.exe`) in, in order: `$TRACE_TOOLS`, `tools/`
/// next to the program, the program's folder, then `PATH`.
pub fn find(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let mut dirs: Vec<PathBuf> = vec![];
    if let Ok(t) = std::env::var("TRACE_TOOLS") {
        dirs.push(t.into());
    }
    if let Ok(me) = std::env::current_exe() {
        if let Some(d) = me.parent() {
            dirs.push(d.join("tools"));
            dirs.push(d.to_path_buf());
            dirs.push(d.join("../tools"));
        }
    }
    if let Some(p) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&p));
    }
    dirs.into_iter().map(|d| d.join(&exe)).find(|p| p.is_file())
}

/// A `Command` for a bundled tool, with no console window on Windows.
pub fn command(name: &str) -> io::Result<Command> {
    let path = find(name).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{name} not found (it ships in Trace's tools folder)"),
        )
    })?;
    let mut c = Command::new(path);
    hide_window(&mut c);
    Ok(c)
}

pub(crate) fn hide_window(_c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        _c.creation_flags(0x0800_0000);
    }
}

/// Runs a tool and returns stdout as text; fails with stderr on a non-zero exit.
pub fn run(name: &str, args: &[&str], timeout: Duration) -> io::Result<String> {
    let out = output(name, args, timeout)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let err = if err.is_empty() {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        } else {
            err
        };
        return Err(io::Error::other(if err.is_empty() {
            format!("{name} failed")
        } else {
            err
        }));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Runs a tool with a time limit; kills it if it runs over.
pub fn output(name: &str, args: &[&str], timeout: Duration) -> io::Result<Output> {
    let mut c = command(name)?;
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = c.spawn()?;
    wait_timeout(child, timeout)
}

pub(crate) fn wait_timeout(mut child: Child, timeout: Duration) -> io::Result<Output> {
    // Drain the pipes on threads so a chatty tool cannot block.
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let t1 = std::thread::spawn(move || {
        let mut v = vec![];
        if let Some(s) = so.as_mut() {
            let _ = s.read_to_end(&mut v);
        }
        v
    });
    let t2 = std::thread::spawn(move || {
        let mut v = vec![];
        if let Some(s) = se.as_mut() {
            let _ = s.read_to_end(&mut v);
        }
        v
    });
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the device did not answer in time",
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok(Output {
        status,
        stdout: t1.join().unwrap_or_default(),
        stderr: t2.join().unwrap_or_default(),
    })
}
