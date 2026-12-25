use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

pub use data::log::Error;

const MAX_LOG_FILE_SIZE: u64 = 50 * 1024 * 1024; // 50 MB

enum LogMessage {
    Content(Vec<u8>),
    Flush,
    Shutdown,
}

pub fn setup(is_debug: bool) -> Result<(), Error> {
    let default_level = if is_debug {
        log::Level::Debug
    } else {
        log::Level::Info
    };

    let level_filter = std::env::var("RUST_LOG")
        .ok()
        .as_deref()
        .map(str::parse::<log::Level>)
        .transpose()?
        .unwrap_or(default_level)
        .to_level_filter();

    let mut io_sink = fern::Dispatch::new().format(|out, message, record| {
        out.finish(format_args!(
            "{}:{} -- {}",
            chrono::Local::now().format("%H:%M:%S%.3f"),
            record.level(),
            message
        ));
    });

    if is_debug {
        io_sink = io_sink.chain(std::io::stdout());
    } else {
        let log_path = data::log::path()?;
        rotate(&log_path)?;

        let logger: Box<dyn Write + Send> = Box::new(BackgroundLogger::new(log_path)?);

        io_sink = io_sink.chain(logger);
    }

    fern::Dispatch::new()
        .level(log::LevelFilter::Off)
        .level_for("panic", log::LevelFilter::Error)
        .level_for("iced_wgpu", log::LevelFilter::Info)
        .level_for("data", level_filter)
        .level_for("hawk_data", level_filter)
        .level_for("exchange", level_filter)
        .level_for("hawk_exchange", level_filter)
        .level_for("hawk_terminal", level_filter)
        .level_for("flowsurface", level_filter)
        .chain(io_sink)
        .apply()?;

    std::panic::set_hook(Box::new(|info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            *s
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.as_str()
        } else {
            "unknown panic payload"
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let backtrace = std::backtrace::Backtrace::capture();
        let panic_msg = format!("Panic at {location}: {payload}\nBacktrace:\n{backtrace}");

        log::error!(target: "panic", "{panic_msg}");

        if let Ok(path) = data::log::path()
            && let Some(parent) = path.parent()
        {
            let crash_log_path = parent.join("hawk-crash.log");
            let _ = std::fs::write(
                crash_log_path,
                format!(
                    "{}: {}\n",
                    chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
                    panic_msg
                ),
            );
        }
    }));

    Ok(())
}

/// Makes the log at `log_path` the previous one, in place of the one before it.
fn rotate(log_path: &Path) -> io::Result<()> {
    let path = PathBuf::from(".");

    let dir = log_path.parent().unwrap_or(&path);

    let previous_log_path = dir.join("hawk-previous.log");

    if previous_log_path.exists() {
        fs::remove_file(&previous_log_path)?;
    }

    if log_path.exists() {
        fs::rename(log_path, &previous_log_path)?;
    }

    Ok(())
}

struct BackgroundLogger {
    sender: mpsc::Sender<LogMessage>,
    _thread_handle: thread::JoinHandle<()>,
}

impl BackgroundLogger {
    fn new(path: PathBuf) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel();

        let thread_handle = thread::Builder::new()
            .name("logger-thread".to_string())
            .spawn(move || {
                let mut logger = match Logger::new(path, MAX_LOG_FILE_SIZE) {
                    Ok(logger) => logger,
                    Err(e) => {
                        eprintln!("Failed to initialize logger: {}", e);
                        return;
                    }
                };

                loop {
                    match receiver.recv() {
                        Ok(LogMessage::Content(data)) => {
                            if let Err(e) = logger.write_all(&data) {
                                eprintln!("Logging error: {}", e);
                            }
                        }
                        Ok(LogMessage::Flush) => {
                            if let Err(e) = logger.flush() {
                                eprintln!("Error flushing logs: {}", e);
                            }
                        }
                        Ok(LogMessage::Shutdown) | Err(_) => break,
                    }
                }
            })?;

        Ok(BackgroundLogger {
            sender,
            _thread_handle: thread_handle,
        })
    }
}

impl Write for BackgroundLogger {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = buf.len();
        self.sender
            .send(LogMessage::Content(buf.to_vec()))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "Logger thread disconnected"))?;
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sender
            .send(LogMessage::Flush)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "Logger thread disconnected"))?;
        Ok(())
    }
}

impl Drop for BackgroundLogger {
    fn drop(&mut self) {
        let _ = self.sender.send(LogMessage::Shutdown);
    }
}

/// Writes the log and keeps it under `max_size`: a full one becomes the previous log and a new
/// one is begun. Logging never ends the app, whatever fills the file.
struct Logger {
    path: PathBuf,
    /// `None` while no log can be opened; what is logged then is lost.
    file: Option<fs::File>,
    current_size: u64,
    max_size: u64,
}

impl Logger {
    fn new(path: PathBuf, max_size: u64) -> io::Result<Self> {
        let (file, current_size) = Self::open(&path)?;
        Ok(Logger {
            path,
            file: Some(file),
            current_size,
            max_size,
        })
    }

    fn open(path: &Path) -> io::Result<(fs::File, u64)> {
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let size = file.metadata()?.len();
        Ok((file, size))
    }

    /// Begins a new file. If the full one cannot be moved away, it is written no further.
    fn begin_new_file(&mut self) {
        // closed first: Windows moves no file that is open without sharing
        self.file = None;
        self.current_size = 0;
        match rotate(&self.path).and_then(|()| Self::open(&self.path)) {
            Ok((file, size)) => {
                self.file = Some(file);
                self.current_size = size;
            }
            Err(e) => eprintln!("The log is full and cannot be rotated: {e}"),
        }
    }
}

impl Write for Logger {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let buf_len = buf.len() as u64;

        if self.current_size + buf_len > self.max_size {
            self.begin_new_file();
        }

        // counted while there is no file too, so that opening one is tried again now and then
        let bytes = match &mut self.file {
            Some(file) => file.write(buf)?,
            None => buf.len(),
        };
        self.current_size += bytes as u64;

        Ok(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), fs::File::flush)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_log_becomes_the_previous_one_and_logging_goes_on() {
        let dir = std::env::temp_dir().join(format!("hawk-logger-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hawk-current.log");
        let previous = dir.join("hawk-previous.log");

        let mut logger = Logger::new(path.clone(), 100).unwrap();
        for line in 0..35 {
            logger
                .write_all(format!("line {line:04}\n").as_bytes())
                .unwrap();
        }
        logger.flush().unwrap();
        let (now, before) = (
            fs::read_to_string(&path).unwrap(),
            fs::read_to_string(&previous).unwrap(),
        );
        assert!(now.ends_with("line 0034\n") && now.len() <= 100, "{now}");
        assert!(
            before.starts_with("line 0020") && before.len() == 100,
            "{before}"
        );
        drop(logger);
        let _ = fs::remove_dir_all(&dir);
    }
}
