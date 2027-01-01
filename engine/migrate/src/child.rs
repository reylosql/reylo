//! A command this program runs for its user, as `reylo migrate deploy --dry-run -- <command>` and
//! `reylo run` do: the signals meant for this run are passed on to it, and its exit code is this
//! run's.

/// How a command ended: its exit code, and the last signal this run was sent while it ran.
pub struct Ended {
    pub code: i32,
    pub signal: Option<i32>,
}

/// Runs `command` to its end, with `input` on its standard input where there is one. A command that
/// doesn't read its input whole is no failure. `signals` are the run's, for every command it runs:
/// once listened for, they no longer end it by themselves.
pub async fn run(mut command: tokio::process::Command, input: Option<std::sync::Arc<str>>, signals: &mut Signals) -> std::io::Result<Ended> {
    let own_group = !interactive();
    #[cfg(unix)]
    if own_group {
        command.process_group(0);
    }
    if input.is_some() {
        command.stdin(std::process::Stdio::piped());
    }
    let mut child = command.spawn()?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(input.as_bytes()).await;
            let _ = stdin.shutdown().await;
        });
    }
    Ok(wait(child, own_group, signals).await)
}

/// The signals this run passes on to the command it runs, listened for from before the command
/// starts, so that none ends this run before it has dropped the shadow.
pub struct Signals {
    #[cfg(unix)]
    interrupt: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    terminate: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    hangup: Option<tokio::signal::unix::Signal>,
    #[cfg(windows)]
    interrupt: Option<tokio::signal::windows::CtrlC>,
}

impl Signals {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Signals {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Signals { interrupt: signal(SignalKind::interrupt()).ok(), terminate: signal(SignalKind::terminate()).ok(), hangup: (!ignored(libc::SIGHUP)).then(|| signal(SignalKind::hangup()).ok()).flatten() }
        }
        #[cfg(windows)]
        {
            Signals { interrupt: tokio::signal::windows::ctrl_c().ok() }
        }
        #[cfg(not(any(unix, windows)))]
        {
            Signals {}
        }
    }

    /// A signal received and not yet told of, as one that came while this run's own thread was busy.
    pub async fn pending(&mut self) -> Option<i32> {
        // The runtime hears of a signal only once it is given a turn to wait.
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        tokio::select! {
            biased;
            signal = self.next() => Some(signal),
            () = std::future::ready(()) => None,
        }
    }

    /// The next signal received.
    pub async fn next(&mut self) -> i32 {
        #[cfg(unix)]
        {
            async fn on(stream: &mut Option<tokio::signal::unix::Signal>, n: i32) -> Option<i32> {
                stream.as_mut()?.recv().await.map(|()| n)
            }
            tokio::select! {
                Some(n) = on(&mut self.interrupt, libc::SIGINT) => n,
                Some(n) = on(&mut self.terminate, libc::SIGTERM) => n,
                Some(n) = on(&mut self.hangup, libc::SIGHUP) => n,
                else => std::future::pending().await,
            }
        }
        // The console gives Ctrl-C to every process at it, this run's command among them.
        #[cfg(windows)]
        {
            if let Some(interrupt) = &mut self.interrupt {
                if interrupt.recv().await.is_some() {
                    return SIGINT;
                }
            }
            std::future::pending().await
        }
        #[cfg(not(any(unix, windows)))]
        {
            std::future::pending().await
        }
    }
}

/// Whether this run was started to ignore `signal`, as `nohup` starts one: listening for it would
/// have it heard again.
#[cfg(unix)]
fn ignored(signal: i32) -> bool {
    // SAFETY: with no new action, sigaction only writes the one in place into `now`.
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &mut now) == 0 && now.sa_sigaction == libc::SIG_IGN
    }
}

/// The command's exit code, waited for while a signal meant for this run is passed on: to the
/// command's own process group, or, where it shares this run's at a terminal, to the command, but an
/// interrupt the terminal gave the whole group. Whatever of an own group is still running when the
/// command exits is ended. A command a signal ended exits as a shell reports it, 128 and the signal's
/// number.
pub(crate) async fn wait(mut child: tokio::process::Child, own_group: bool, signals: &mut Signals) -> Ended {
    let pid = child.id().map(|pid| pid as i32);
    let mut last = None;
    let code = loop {
        tokio::select! {
            biased;
            signal = signals.next() => {
                last = Some(signal);
                match pid {
                    Some(pid) if own_group => signal_group(pid, signal),
                    Some(pid) if signal != SIGINT => signal_process(pid, signal),
                    _ => {}
                }
            }
            status = child.wait() => break match status {
                Ok(status) => exit_code(status),
                Err(_) => 1,
            },
        }
    };
    if let (Some(pid), true) = (pid, own_group) {
        end_group(pid).await;
    }
    Ended { code, signal: last }
}

/// An interrupt's number, which a shell adds to 128 on Windows too.
const SIGINT: i32 = 2;

/// Whether this run is in front at a terminal, where the terminal's signals reach its whole group.
pub(crate) fn interactive() -> bool {
    #[cfg(unix)]
    // SAFETY: isatty, tcgetpgrp and getpgrp only read.
    unsafe {
        libc::isatty(0) == 1 && libc::tcgetpgrp(0) == libc::getpgrp()
    }
    #[cfg(not(unix))]
    false
}

fn signal_process(pid: i32, signal: i32) {
    #[cfg(unix)]
    // SAFETY: kill(2) of the command this run started and has not reaped yet.
    unsafe {
        libc::kill(pid, signal);
    }
    #[cfg(not(unix))]
    let _ = (pid, signal);
}

fn signal_group(pid: i32, signal: i32) {
    #[cfg(unix)]
    // SAFETY: kill(2) of the process group this run made for the command.
    unsafe {
        libc::kill(-pid, signal);
    }
    #[cfg(not(unix))]
    let _ = (pid, signal);
}

/// Ends what is left of the command's process group: asked to stop, then, after five seconds, made to.
async fn end_group(pid: i32) {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only asks whether any process of the group this run made is left.
        let alive = || unsafe { libc::kill(-pid, 0) == 0 };
        if !alive() {
            return;
        }
        signal_group(pid, libc::SIGTERM);
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if !alive() {
                return;
            }
        }
        signal_group(pid, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + signal;
    }
    status.code().unwrap_or(1)
}
