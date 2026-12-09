//! Terminal lifecycle. Only sequences that the desktop widget documents as supported are emitted:
//! alternate screen, bracketed paste and SGR mouse (modes 1000 + 1006 only; no "any motion" 1003,
//! no kitty keyboard protocol, no focus events, no OSC queries).

use fw_core::Result;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{self, Event as CtEvent};
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use ratatui::crossterm::{cursor, execute};
use std::io::{Stdout, Write, stdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1006h";
const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1000l";
const PASTE_ON: &str = "\x1b[?2004h";
const PASTE_OFF: &str = "\x1b[?2004l";

static MOUSE: AtomicBool = AtomicBool::new(false);

fn restore_terminal() {
    let mut out = stdout();
    let mouse_off = if MOUSE.load(Ordering::SeqCst) { MOUSE_OFF } else { "" };
    let _ = write!(out, "{mouse_off}{PASTE_OFF}\x1b[0m");
    let _ = execute!(out, cursor::Show, LeaveAlternateScreen);
    let _ = disable_raw_mode();
    let _ = out.flush();
}

fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            previous(info);
        }));
    });
}

/// `Stdout` wrapper that ignores I/O errors during terminal teardown so `ratatui::Terminal::drop`
/// cannot panic in `eprintln!` when the controlling PTY has already closed (`EIO`/`BrokenPipe`).
pub struct TermWriter {
    out: Stdout,
    tearing_down: Arc<AtomicBool>,
}

impl Write for TermWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.out.write(buf) {
            Ok(n) => Ok(n),
            Err(_) if self.tearing_down.load(Ordering::SeqCst) => Ok(buf.len()),
            Err(err) => Err(err),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.out.flush() {
            Ok(()) => Ok(()),
            Err(_) if self.tearing_down.load(Ordering::SeqCst) => Ok(()),
            Err(err) => Err(err),
        }
    }
}

/// RAII guard: restores the terminal on drop, on panic and on early return.
pub struct Term {
    pub terminal: Terminal<CrosstermBackend<TermWriter>>,
    tearing_down: Arc<AtomicBool>,
}

impl Term {
    pub fn enter(mouse: bool) -> Result<Term> {
        install_panic_hook();
        enable_raw_mode()?;
        let mut out = stdout();
        execute!(out, EnterAlternateScreen, cursor::Hide)?;
        write!(out, "{PASTE_ON}")?;
        MOUSE.store(mouse, Ordering::SeqCst);
        if mouse {
            write!(out, "{MOUSE_ON}")?;
        }
        out.flush()?;
        let tearing_down = Arc::new(AtomicBool::new(false));
        let writer = TermWriter { out, tearing_down: tearing_down.clone() };
        let terminal = Terminal::new(CrosstermBackend::new(writer))?;
        Ok(Term { terminal, tearing_down })
    }

    /// Writes raw bytes (e.g. an OSC 52 sequence) straight to the terminal.
    pub fn write_raw(&mut self, text: &str) {
        let mut out = stdout();
        let _ = write!(out, "{text}");
        let _ = out.flush();
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        restore_terminal();
        self.tearing_down.store(true, Ordering::SeqCst);
    }
}

/// Awaits a termination signal (`SIGTERM`, `SIGHUP`, or `SIGINT` on Unix).
pub(crate) async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut hup), Ok(mut int)) =
            (signal(SignalKind::terminate()), signal(SignalKind::hangup()), signal(SignalKind::interrupt()))
        else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = hup.recv() => {}
            _ = int.recv() => {}
        }
    }
    #[cfg(not(unix))]
    std::future::pending::<()>().await
}

/// Handle to the terminal event reader thread. Dropping it asks the thread to stop.
pub struct InputTask {
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    wake: Option<std::io::PipeWriter>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl InputTask {
    fn signal_stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        drop(self.wake.take());
    }

    /// Stops the stdin reader thread and waits until it exits so the next screen owns stdin exclusively.
    pub async fn stop(mut self) {
        self.signal_stop();
        if let Some(handle) = self.handle.take() {
            let _ = tokio::time::timeout(
                Duration::from_millis(200),
                tokio::task::spawn_blocking(move || {
                    let _ = handle.join();
                }),
            )
            .await;
        }
    }
}

impl Drop for InputTask {
    fn drop(&mut self) {
        self.signal_stop();
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FdState {
    Ready,
    Timeout,
    Woken,
    Closed,
    Fallback,
}

#[cfg(unix)]
fn classify_input_revents(rev: rustix::event::PollFlags, is_tty: impl FnOnce() -> bool) -> FdState {
    use rustix::event::PollFlags;
    if rev.intersects(PollFlags::HUP | PollFlags::ERR) {
        FdState::Closed
    } else if rev.contains(PollFlags::NVAL) {
        if is_tty() { FdState::Fallback } else { FdState::Closed }
    } else if rev.contains(PollFlags::IN) {
        FdState::Ready
    } else {
        FdState::Timeout
    }
}

#[cfg(unix)]
fn poll_fd<F: std::os::fd::AsFd, W: std::os::fd::AsFd>(
    input: &F,
    wake: Option<&W>,
    timeout_ms: u32,
    is_tty: impl FnOnce() -> bool,
) -> FdState {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let ts = Timespec::try_from(Duration::from_millis(u64::from(timeout_ms))).unwrap_or_default();
    let (res, input_rev, wake_rev) = match wake {
        Some(w) => {
            let mut fds = [PollFd::new(input, PollFlags::IN), PollFd::new(w, PollFlags::IN)];
            let res = poll(&mut fds, Some(&ts));
            (res, fds[0].revents(), Some(fds[1].revents()))
        }
        None => {
            let mut fds = [PollFd::new(input, PollFlags::IN)];
            let res = poll(&mut fds, Some(&ts));
            (res, fds[0].revents(), None)
        }
    };
    if let Some(wr) = wake_rev
        && wr.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
    {
        return FdState::Woken;
    }
    match res {
        Ok(0) => FdState::Timeout,
        Err(e) if e == rustix::io::Errno::INTR => FdState::Timeout,
        Err(_) => FdState::Closed,
        Ok(_) => classify_input_revents(input_rev, is_tty),
    }
}

enum PollStep {
    Sent,
    Empty,
    Stop,
}

fn poll_crossterm_once(tx: &UnboundedSender<CtEvent>, stop: &AtomicBool, timeout: Duration) -> PollStep {
    match event::poll(timeout) {
        Ok(true) => {
            if stop.load(Ordering::SeqCst) {
                return PollStep::Stop;
            }
            match event::read() {
                Ok(ev) => {
                    if tx.send(ev).is_err() {
                        PollStep::Stop
                    } else {
                        PollStep::Sent
                    }
                }
                Err(_) => PollStep::Stop,
            }
        }
        Ok(false) => PollStep::Empty,
        Err(_) => PollStep::Stop,
    }
}

/// Reads terminal events on a dedicated thread and forwards them until stopped or the TTY closes.
pub fn spawn_input(tx: UnboundedSender<CtEvent>) -> InputTask {
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    let (wake_r, wake_w) = std::io::pipe().ok().unzip();
    let stop_flag = stop.clone();
    let handle = std::thread::spawn(move || {
        #[cfg(unix)]
        {
            use std::io::IsTerminal;
            let stdin = std::io::stdin();
            let mut fallback = false;
            while !stop_flag.load(Ordering::SeqCst) {
                if !fallback {
                    match poll_fd(&stdin, wake_r.as_ref(), 100, || stdin.is_terminal()) {
                        FdState::Woken | FdState::Closed => break,
                        FdState::Fallback => fallback = true,
                        FdState::Ready | FdState::Timeout => {
                            loop {
                                if stop_flag.load(Ordering::SeqCst)
                                    || matches!(
                                        poll_fd(&stdin, wake_r.as_ref(), 0, || stdin.is_terminal()),
                                        FdState::Woken | FdState::Closed
                                    )
                                {
                                    return;
                                }
                                match poll_crossterm_once(&tx, &stop_flag, Duration::ZERO) {
                                    PollStep::Sent => {}
                                    PollStep::Empty => break,
                                    PollStep::Stop => return,
                                }
                            }
                            continue;
                        }
                    }
                }
                if matches!(poll_crossterm_once(&tx, &stop_flag, Duration::from_millis(25)), PollStep::Stop) {
                    break;
                }
            }
        }
        #[cfg(not(unix))]
        {
            while !stop_flag.load(Ordering::SeqCst) {
                if matches!(poll_crossterm_once(&tx, &stop_flag, Duration::from_millis(25)), PollStep::Stop) {
                    break;
                }
            }
        }
    });
    InputTask {
        stop,
        #[cfg(unix)]
        wake: wake_w,
        handle: Some(handle),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rustix::event::PollFlags;
    use std::io::{Read, Write};
    use std::time::Instant;

    #[test]
    fn classify_input_revents_handles_hup_err_nval_and_in() {
        assert_eq!(classify_input_revents(PollFlags::HUP, || true), FdState::Closed);
        assert_eq!(classify_input_revents(PollFlags::IN | PollFlags::HUP, || true), FdState::Closed);
        assert_eq!(classify_input_revents(PollFlags::ERR, || true), FdState::Closed);
        assert_eq!(classify_input_revents(PollFlags::NVAL, || false), FdState::Closed);
        assert_eq!(classify_input_revents(PollFlags::NVAL, || true), FdState::Fallback);
        assert_eq!(classify_input_revents(PollFlags::IN, || true), FdState::Ready);
        assert_eq!(classify_input_revents(PollFlags::empty(), || true), FdState::Timeout);
    }

    #[test]
    fn poll_fd_reports_timeout_ready_and_closed_on_pipe_hangup() {
        let (mut r, mut w) = std::io::pipe().expect("pipe");
        let (wake_r, _wake_w) = std::io::pipe().expect("wake pipe");
        assert_eq!(poll_fd(&r, Some(&wake_r), 5, || false), FdState::Timeout);

        w.write_all(b"x").expect("write");
        assert_eq!(poll_fd(&r, Some(&wake_r), 50, || false), FdState::Ready);
        let mut buf = [0u8; 1];
        r.read_exact(&mut buf).expect("read");

        drop(w);
        assert_eq!(poll_fd(&r, Some(&wake_r), 50, || false), FdState::Closed);
    }

    #[test]
    fn poll_fd_wakes_immediately_when_wake_writer_drops() {
        let (r, _w) = std::io::pipe().expect("pipe");
        let (wake_r, wake_w) = std::io::pipe().expect("wake pipe");
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            drop(wake_w);
        });
        let started = Instant::now();
        let state = poll_fd(&r, Some(&wake_r), 5_000, || false);
        t.join().expect("join");
        assert_eq!(state, FdState::Woken);
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}
