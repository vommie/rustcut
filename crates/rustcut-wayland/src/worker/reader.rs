//! Reads what a drag source writes into a pipe, one transfer after the other on a thread of its own (so a drop's
//! files always come after the list read when the drag entered), with a time limit per transfer (a source that hangs
//! must not stall later drops).

use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};

/// How long a source may take for one list of files.
const LIMIT: Duration = Duration::from_secs(3);
/// A file list larger than this is no list RustCut wants.
const MAX_BYTES: usize = 4 << 20;

type Done = Box<dyn FnOnce(Option<String>) + Send>;

pub struct Reader {
    jobs: mpsc::Sender<(OwnedFd, Done)>,
}

impl Reader {
    pub fn spawn() -> std::io::Result<Self> {
        let (jobs, rx) = mpsc::channel::<(OwnedFd, Done)>();
        std::thread::Builder::new()
            .name("rustcut-wayland-read".into())
            .spawn(move || {
                for (fd, done) in rx {
                    let text = read_all(&fd);
                    done(text);
                }
            })?;
        Ok(Self { jobs })
    }

    /// Reads `fd` to its end and calls `done` with the text (`None` on an error or after the time limit).
    pub fn read(&self, fd: OwnedFd, done: impl FnOnce(Option<String>) + Send + 'static) {
        if let Err(mpsc::SendError((_, done))) = self.jobs.send((fd, Box::new(done))) {
            tracing::warn!("[Wayland] The reader thread is gone");
            done(None);
        }
    }
}

fn read_all(fd: &OwnedFd) -> Option<String> {
    let start = Instant::now();
    let mut file = std::fs::File::from(fd.try_clone().ok()?);
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        let left = LIMIT.checked_sub(start.elapsed())?;
        let timeout = Timespec::try_from(left).ok()?;
        let borrowed = fd.as_fd();
        let mut fds = [PollFd::new(&borrowed, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => {
                tracing::warn!("[Wayland] The drag source did not send its file list in time");
                return None;
            }
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => {
                tracing::warn!(error = %e, "[Wayland] The drag source's pipe failed");
                return None;
            }
        }
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend(chunk.iter().take(n));
                if bytes.len() > MAX_BYTES {
                    tracing::warn!("[Wayland] The dropped file list is too large");
                    return None;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                tracing::warn!(error = %e, "[Wayland] The drag source's pipe failed");
                return None;
            }
        }
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn pipe() -> (OwnedFd, std::fs::File) {
        let (r, w) = rustix::pipe::pipe().expect("pipe");
        (r, std::fs::File::from(w))
    }

    #[test]
    fn reads_to_the_end_in_order() {
        let reader = Reader::spawn().expect("reader");
        let (tx, rx) = mpsc::channel();
        for text in ["first", "second"] {
            let (r, mut w) = pipe();
            let tx = tx.clone();
            reader.read(r, move |t| tx.send(t).expect("send"));
            w.write_all(text.as_bytes()).expect("write");
        }
        assert_eq!(rx.recv().expect("recv").as_deref(), Some("first"));
        assert_eq!(rx.recv().expect("recv").as_deref(), Some("second"));
    }

    #[test]
    fn a_closed_pipe_without_data_is_empty() {
        let (r, w) = pipe();
        drop(w);
        assert_eq!(read_all(&r).as_deref(), Some(""));
    }
}
