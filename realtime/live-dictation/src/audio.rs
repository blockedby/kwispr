//! The microphone: a `parec` child that lives only while dictating.

use std::{
    io::{self, Read as _},
    os::unix::process::CommandExt as _,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub struct Capture {
    child: Child,
    stopped: Arc<AtomicBool>,
}

impl Capture {
    /// Starts recording 16 kHz mono. `on_samples` runs on a reader thread; after
    /// the last sample `on_end` gets `true` if the source ended by itself.
    pub fn start(
        device: &str,
        mut on_samples: impl FnMut(Vec<f32>) + Send + 'static,
        on_end: impl FnOnce(bool) + Send + 'static,
    ) -> io::Result<Self> {
        let mut command = Command::new("parec");
        command.args([
            "--raw",
            "--rate=16000",
            "--channels=1",
            "--format=float32le",
            "--latency-msec=20",
            "--client-name=Kwispr Live",
        ]);
        if !device.is_empty() {
            command.arg(format!("--device={device}"));
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped());
        // SAFETY: prctl is async-signal-safe. Even a killed app takes parec along.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let mut pipe = child.stdout.take().expect("stdout is piped");
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                let mut buffer = [0u8; 4096];
                let mut left = 0;
                loop {
                    let n = match pipe.read(&mut buffer[left..]) {
                        Ok(0) => break,
                        Ok(n) => left + n,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    };
                    let whole = n - n % 4;
                    on_samples(
                        buffer[..whole]
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|&b| f32::from_le_bytes(b))
                            .collect(),
                    );
                    buffer.copy_within(whole..n, 0);
                    left = n - whole;
                }
                on_end(!flag.load(Ordering::SeqCst));
            })?;
        Ok(Self { child, stopped })
    }

    pub fn stop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}
