//! Timestamped run log: one file per run, every line echoed to stdout.

use ::evdev::RawEvent;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use feeds::cache::now_secs;

pub struct Log {
    file: Option<File>,
    start: Instant,
}

/// `"<elapsed ms, right-aligned> ms <msg>"`: monotonic time since the run started.
pub fn fmt_line(t_ms: u128, msg: &str) -> String {
    format!("{t_ms:>8} ms {msg}")
}

pub fn fmt_event(node: &str, e: &RawEvent) -> String {
    format!(
        "ev node={node} type={} code={} value={} kernel_t={}.{:06}",
        e.typ, e.code, e.value, e.sec, e.usec
    )
}

impl Log {
    /// Create `<dir>/<name>-<unix secs>.log`.
    pub fn create(dir: &str, name: &str) -> std::io::Result<Log> {
        std::fs::create_dir_all(dir)?;
        let path = Path::new(dir).join(format!("{name}-{}.log", now_secs()));
        let file = File::create(&path)?;
        let mut log = Log {
            file: Some(file),
            start: Instant::now(),
        };
        log.line(&format!(
            "log {} (wall unix {})",
            path.display(),
            now_secs()
        ));
        Ok(log)
    }

    /// Create a log at exactly `path` (the USB probe keeps its live log off `/mnt/us`).
    pub fn create_at(path: &str) -> std::io::Result<Log> {
        let file = File::create(path)?;
        let mut log = Log {
            file: Some(file),
            start: Instant::now(),
        };
        log.line(&format!("log {path} (wall unix {})", now_secs()));
        Ok(log)
    }

    /// A log that only echoes to stdout (tests).
    #[cfg(test)]
    pub fn stdout_only() -> Log {
        Log {
            file: None,
            start: Instant::now(),
        }
    }

    pub fn elapsed_ms(&self) -> u128 {
        self.start.elapsed().as_millis()
    }

    pub fn line(&mut self, msg: &str) {
        let l = fmt_line(self.elapsed_ms(), msg);
        println!("{l}");
        if let Some(f) = &mut self.file {
            let _ = writeln!(f, "{l}");
            let _ = f.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_formats() {
        assert_eq!(fmt_line(42, "hi"), "      42 ms hi");
        let e = RawEvent {
            sec: 5,
            usec: 12,
            typ: 1,
            code: 116,
            value: -1,
        };
        assert_eq!(
            fmt_event("/dev/input/event0", &e),
            "ev node=/dev/input/event0 type=1 code=116 value=-1 kernel_t=5.000012"
        );
    }
}
