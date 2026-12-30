//! Per-run diagnostics directory, `regen.log`, native stderr capture and drop-trace wiring.
//! Install [`RootFileLog`] once with [`install_root_log`]; [`full_logging_scope`] points it at `regen.log` for a run.
//! Without it only the runner's own lines reach `regen.log`.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use log::{LevelFilter, Log, Metadata, Record};

use crate::api::{FinalReport, LogLevel, PhaseProgress};
use crate::system::phase_numbering::{EventKind, PhaseNumbering};

pub fn create_run_diagnostics_dir(logs_root: &Path, mod_name: &str) -> io::Result<PathBuf> {
    let base = logs_root.join("conversion").join(mod_name);
    let stem = format!("{}-pid{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), std::process::id());
    for index in 0..1000 {
        let suffix = if index == 0 { String::new() } else { format!("-{index}") };
        let dir = base.join(format!("{stem}{suffix}"));
        if let Some(parent) = dir.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other(format!("could not allocate a unique run log directory under {}", base.display())))
}

pub trait RunnerSink {
    fn is_cancelled(&self) -> bool;
    fn emit_log(&self, level: LogLevel, message: &str);
    fn emit_status(&self, message: &str);
    fn emit_phase_start(&self, progress: &PhaseProgress);
    fn emit_item_progress(&self, progress: &PhaseProgress);
    fn emit_phase_complete(&self, progress: &PhaseProgress);
    fn emit_complete(&self, mod_path: &str, summary: &FinalReport);
    /// The run-wide phase numbering, for sinks that own one. Wrappers forward it.
    fn numbering(&self) -> Option<&PhaseNumbering> {
        None
    }
    /// Declares how many phases `source` (a track) will run; replaces its earlier figure.
    fn plan_phases(&self, source: &str, count: usize) {
        if let Some(numbering) = self.numbering() {
            numbering.plan(source, count);
        }
    }
}

/// Native drop-trace switch (`conversion_configure_drop_trace`).
pub trait DropTraceConfig {
    fn configure(&self, filter: Option<&str>, path: Option<&str>);
}

fn level_name(level: log::Level) -> &'static str {
    match level {
        log::Level::Error => "ERROR",
        log::Level::Warn => "WARNING",
        log::Level::Info => "INFO",
        log::Level::Debug | log::Level::Trace => "DEBUG",
    }
}

fn log_line(level: &str, message: &str) -> String {
    let now = chrono::Local::now();
    format!("{},{:03} {level} {message}\n", now.format("%Y-%m-%d %H:%M:%S"), now.timestamp_subsec_millis())
}

/// Buffered; [`REGEN_LOG_FLUSH_PERIOD`] bounds what a hard crash or a hang can hide, and ERROR
/// lines and the end of the scope flush at once.
static REGEN_LOG: Mutex<Option<BufWriter<File>>> = Mutex::new(None);
const REGEN_LOG_FLUSH_PERIOD: Duration = Duration::from_secs(1);

fn append_regen_log(text: &str, flush: bool) {
    if let Some(file) = REGEN_LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = file.write_all(text.as_bytes());
        if flush {
            let _ = file.flush();
        }
    }
}

fn write_regen_log(level: &str, message: &str) {
    append_regen_log(&log_line(level, message), level == "ERROR");
}

pub fn write_regen_log_raw(text: &str) {
    append_regen_log(text, false);
}

fn spawn_regen_log_flusher(stop: mpsc::Receiver<()>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while let Err(mpsc::RecvTimeoutError::Timeout) = stop.recv_timeout(REGEN_LOG_FLUSH_PERIOD) {
            if let Some(file) = REGEN_LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                let _ = file.flush();
            }
        }
    })
}

pub struct RootFileLog;

impl Log for RootFileLog {
    fn enabled(&self, metadata: &Metadata) -> bool {
        // symphonia logs two INFO lines per Ogg stream it opens: 468,678 of a Starfield run's 516,437 lines.
        metadata.level() <= log::Level::Warn
            || (metadata.level() == log::Level::Info && !metadata.target().starts_with("symphonia"))
    }
    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            write_regen_log(level_name(record.level()), &record.args().to_string());
        }
    }
    fn flush(&self) {
        append_regen_log("", true);
    }
}

static ROOT_LOG: RootFileLog = RootFileLog;

/// Returns false when another logger owns the slot.
pub fn install_root_log() -> bool {
    log::set_logger(&ROOT_LOG).is_ok()
}

pub struct LoggedRunner<'a, R: RunnerSink> {
    runner: &'a R,
}

impl<R: RunnerSink> LoggedRunner<'_, R> {
    pub fn is_cancelled(&self) -> bool {
        self.runner.is_cancelled()
    }

    pub fn emit_log(&self, level: LogLevel, message: &str) {
        let name = match level {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARNING",
            LogLevel::Error => "ERROR",
        };
        write_regen_log(name, message);
        self.runner.emit_log(level, message);
    }

    pub fn emit_status(&self, message: &str) {
        write_regen_log("INFO", &format!("[status] {message}"));
        self.runner.emit_status(message);
    }

    pub fn numbering(&self) -> Option<&PhaseNumbering> {
        self.runner.numbering()
    }

    fn stamped(&self, kind: EventKind, progress: &PhaseProgress) -> PhaseProgress {
        let mut stamped = progress.clone();
        if let Some(numbering) = self.runner.numbering() {
            numbering.stamp(kind, &mut stamped);
        }
        stamped
    }

    pub fn emit_phase_start(&self, progress: &PhaseProgress) {
        let progress = self.stamped(EventKind::Start, progress);
        write_regen_log("INFO", &format!("[phase_start] {progress}"));
        self.runner.emit_phase_start(&progress);
    }

    pub fn emit_item_progress(&self, progress: &PhaseProgress) {
        self.runner.emit_item_progress(&self.stamped(EventKind::Item, progress));
    }

    pub fn emit_phase_complete(&self, progress: &PhaseProgress) {
        let progress = self.stamped(EventKind::Complete, progress);
        write_regen_log("INFO", &format!("[phase_complete] {progress}"));
        self.runner.emit_phase_complete(&progress);
    }

    pub fn emit_complete(&self, mod_path: &str, summary: &FinalReport) {
        write_regen_log("INFO", &format!("[complete] {mod_path} {summary}"));
        self.runner.emit_complete(mod_path, summary);
    }
}

struct ScopeGuard<'a> {
    drop_trace: &'a dyn DropTraceConfig,
    previous_max_level: LevelFilter,
    flusher: Option<(mpsc::Sender<()>, JoinHandle<()>)>,
}

impl Drop for ScopeGuard<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            write_regen_log("ERROR", "Conversion failed");
        }
        self.drop_trace.configure(None, None);
        log::set_max_level(self.previous_max_level);
        if let Some((stop, flusher)) = self.flusher.take() {
            drop(stop);
            let _ = flusher.join();
        }
        if let Some(mut file) = REGEN_LOG.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = file.flush();
        }
    }
}

/// Runs `body` with `regen.log` and `native_stderr.log` recording, and the drop trace taken from `MODBOX_TRACE_DROPS` /
/// `MODBOX_TRACE_DROPS_FILE`. Everything is restored when `body` returns or panics.
pub fn full_logging_scope<R: RunnerSink, T>(
    diagnostics_root: &Path,
    runner: &R,
    drop_trace: &dyn DropTraceConfig,
    body: impl FnOnce(&LoggedRunner<R>) -> T,
) -> io::Result<T> {
    full_logging_scope_with_drop_trace(diagnostics_root, runner, drop_trace, None, body)
}

/// [`full_logging_scope`] with an explicit drop-trace filter that overrides the environment and
/// writes `drop_trace.log` in `diagnostics_root`.
pub fn full_logging_scope_with_drop_trace<R: RunnerSink, T>(
    diagnostics_root: &Path,
    runner: &R,
    drop_trace: &dyn DropTraceConfig,
    drop_trace_filter: Option<&str>,
    body: impl FnOnce(&LoggedRunner<R>) -> T,
) -> io::Result<T> {
    crate::util::named_fs::create_dir_all(diagnostics_root)?;
    let file = OpenOptions::new().create(true).write(true).truncate(true).open(diagnostics_root.join("regen.log"))?;
    *REGEN_LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(BufWriter::new(file));
    let previous_max_level = log::max_level();
    log::set_max_level(LevelFilter::Info);
    let (stop_flusher, flusher_stop) = mpsc::channel();
    let _guard = ScopeGuard {
        drop_trace,
        previous_max_level,
        flusher: Some((stop_flusher, spawn_regen_log_flusher(flusher_stop))),
    };

    let trace_filter = drop_trace_filter
        .map(str::to_owned)
        .or_else(|| std::env::var("MODBOX_TRACE_DROPS").ok())
        .filter(|v| !v.is_empty());
    match trace_filter.as_deref() {
        None => drop_trace.configure(None, None),
        Some(filter) => {
            let path = std::env::var("MODBOX_TRACE_DROPS_FILE")
                .ok()
                .filter(|v| drop_trace_filter.is_none() && !v.is_empty())
                .unwrap_or_else(|| diagnostics_root.join("drop_trace.log").to_string_lossy().into_owned());
            drop_trace.configure(Some(filter), Some(&path));
        }
    }

    native_stderr_tee(&diagnostics_root.join("native_stderr.log"), || {
        let logged = LoggedRunner { runner };
        logged.emit_log(LogLevel::Info, &format!("Full logging enabled: {}", diagnostics_root.display()));
        body(&logged)
    })
}

/// Appends everything written to the process's stderr handle while `body` runs to `log_path`,
/// still passing it through to the real stderr.
pub fn native_stderr_tee<T>(log_path: &Path, body: impl FnOnce() -> T) -> io::Result<T> {
    if let Some(parent) = log_path.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    let sink = OpenOptions::new().create(true).append(true).open(log_path)?;
    Ok(tee::run(sink, body))
}

#[cfg(windows)]
mod tee {
    use std::fs::File;
    use std::io::Write;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, SetStdHandle};
    use windows_sys::Win32::System::Pipes::CreatePipe;

    struct SendHandle(HANDLE);
    // SAFETY: a Win32 handle is just an id; ownership is handed to the pump thread.
    unsafe impl Send for SendHandle {}

    struct Restore {
        original: HANDLE,
        write_end: HANDLE,
        pump: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: handles were created/queried in `run` and are released exactly once here.
            unsafe {
                SetStdHandle(STD_ERROR_HANDLE, self.original);
                CloseHandle(self.write_end);
            }
            if let Some(pump) = self.pump.take() {
                let _ = pump.join();
            }
        }
    }

    pub(super) fn run<T>(mut sink: File, body: impl FnOnce() -> T) -> T {
        let (mut read_end, mut write_end): (HANDLE, HANDLE) = (null_mut(), null_mut());
        // SAFETY: out pointers are valid; default security and buffer size.
        let created = unsafe { CreatePipe(&mut read_end, &mut write_end, null_mut(), 0) };
        if created == 0 {
            return body();
        }
        // SAFETY: querying the current stderr handle.
        let original = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
        // SAFETY: write_end is a valid pipe handle.
        unsafe { SetStdHandle(STD_ERROR_HANDLE, write_end) };
        let reader = SendHandle(read_end);
        let passthrough = SendHandle(original);
        let pump = std::thread::Builder::new()
            .name("conversion-native-stderr-tee".into())
            .spawn(move || {
                let (reader, passthrough) = (reader, passthrough);
                let mut buf = [0u8; 65536];
                loop {
                    let mut read = 0u32;
                    // SAFETY: buf is valid for buf.len() bytes.
                    let ok = unsafe { ReadFile(reader.0, buf.as_mut_ptr(), buf.len() as u32, &mut read, null_mut()) };
                    if ok == 0 || read == 0 {
                        break;
                    }
                    if !passthrough.0.is_null() && passthrough.0 as isize != -1 {
                        let mut written = 0u32;
                        // SAFETY: the first `read` bytes of buf are initialised.
                        unsafe { WriteFile(passthrough.0, buf.as_ptr(), read, &mut written, null_mut()) };
                    }
                    let _ = sink.write_all(&buf[..read as usize]);
                }
                // SAFETY: the pump owns the read end.
                unsafe { CloseHandle(reader.0) };
            })
            .ok();
        let _restore = Restore { original, write_end, pump };
        body()
    }
}

#[cfg(not(windows))]
mod tee {
    pub(super) fn run<T>(_sink: std::fs::File, body: impl FnOnce() -> T) -> T {
        body()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct FakeRunner {
        events: RefCell<Vec<String>>,
    }

    impl RunnerSink for FakeRunner {
        fn is_cancelled(&self) -> bool {
            false
        }
        fn emit_log(&self, level: LogLevel, message: &str) {
            self.events.borrow_mut().push(format!("log {level:?} {message}"));
        }
        fn emit_status(&self, message: &str) {
            self.events.borrow_mut().push(format!("status {message}"));
        }
        fn emit_phase_start(&self, _: &PhaseProgress) {}
        fn emit_item_progress(&self, _: &PhaseProgress) {}
        fn emit_phase_complete(&self, _: &PhaseProgress) {}
        fn emit_complete(&self, _: &str, _: &FinalReport) {}
    }

    #[derive(Default)]
    struct FakeTrace {
        calls: RefCell<Vec<(Option<String>, Option<String>)>>,
    }

    impl DropTraceConfig for FakeTrace {
        fn configure(&self, filter: Option<&str>, path: Option<&str>) {
            self.calls.borrow_mut().push((filter.map(String::from), path.map(String::from)));
        }
    }

    #[test]
    fn decoder_info_lines_stay_out_of_the_log() {
        let enabled = |level, target| RootFileLog.enabled(&Metadata::builder().level(level).target(target).build());
        assert!(!enabled(log::Level::Info, "symphonia_format_ogg::demuxer"));
        assert!(enabled(log::Level::Warn, "symphonia_format_ogg::demuxer"));
        assert!(enabled(log::Level::Info, "bacup_driver::regen"));
        assert!(!enabled(log::Level::Debug, "bacup_driver::regen"));
    }

    // One test: the scope owns process-global state (regen.log sink, env vars, stderr handle).
    #[test]
    fn full_logging_scope_records_traces_and_restores() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: only this test touches these variables.
        unsafe {
            std::env::remove_var("MODBOX_TRACE_DROPS");
            std::env::remove_var("MODBOX_TRACE_DROPS_FILE");
        }
        let (runner, trace) = (FakeRunner::default(), FakeTrace::default());
        let on_disk = || source_vfs::read_to_string(dir.path().join("regen.log")).unwrap();
        full_logging_scope(dir.path(), &runner, &trace, |logged| {
            logged.emit_log(LogLevel::Warn, "runner warning");
            let _ = writeln!(io::stderr(), "native timing detail");
            logged.emit_log(LogLevel::Error, "runner error");
            assert!(on_disk().contains("ERROR runner error"), "an ERROR line flushes at once");
            logged.emit_log(LogLevel::Info, "quiet line");
            let deadline = std::time::Instant::now() + REGEN_LOG_FLUSH_PERIOD * 5;
            while !on_disk().contains("INFO quiet line") {
                assert!(std::time::Instant::now() < deadline, "the flusher writes buffered lines");
                std::thread::sleep(Duration::from_millis(50));
            }
        })
        .unwrap();
        assert_eq!(*trace.calls.borrow(), vec![(None, None), (None, None)]);
        let content = source_vfs::read_to_string(dir.path().join("regen.log")).unwrap();
        assert!(content.contains("Full logging enabled") && content.contains("WARNING runner warning"));
        assert!(!dir.path().join("drop_trace.log").exists());
        assert!(runner.events.borrow().contains(&"log Warn runner warning".to_string()));
        assert!(source_vfs::read_to_string(dir.path().join("native_stderr.log")).unwrap().contains("native timing detail"));

        // SAFETY: as above.
        unsafe { std::env::set_var("MODBOX_TRACE_DROPS", "FACT:VENC") };
        let trace = FakeTrace::default();
        full_logging_scope(dir.path(), &runner, &trace, |_| ()).unwrap();
        unsafe { std::env::remove_var("MODBOX_TRACE_DROPS") };
        let expected = dir.path().join("drop_trace.log").to_string_lossy().into_owned();
        assert_eq!(*trace.calls.borrow(), vec![(Some("FACT:VENC".into()), Some(expected.clone())), (None, None)]);

        // An explicit filter wins over the environment and needs no env var at all.
        unsafe { std::env::set_var("MODBOX_TRACE_DROPS_FILE", "ignored.log") };
        let trace = FakeTrace::default();
        full_logging_scope_with_drop_trace(dir.path(), &runner, &trace, Some("CELL"), |_| ()).unwrap();
        unsafe { std::env::remove_var("MODBOX_TRACE_DROPS_FILE") };
        assert_eq!(*trace.calls.borrow(), vec![(Some("CELL".into()), Some(expected)), (None, None)]);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            full_logging_scope(dir.path(), &runner, &FakeTrace::default(), |_| panic!("boom")).unwrap()
        }));
        assert!(result.is_err());
        assert!(REGEN_LOG.lock().unwrap().is_none());
    }

    #[test]
    fn run_diagnostics_dir_is_unique() {
        let dir = tempfile::tempdir().unwrap();
        let first = create_run_diagnostics_dir(dir.path(), "SeventySix").unwrap();
        let second = create_run_diagnostics_dir(dir.path(), "SeventySix").unwrap();
        assert_ne!(first, second);
        assert_eq!(first.parent().unwrap(), dir.path().join("conversion").join("SeventySix"));
        assert!(first.is_dir() && second.is_dir());
    }
}
