//! Scratch space for tests that need a real filesystem (process/testing.md), plus the
//! capturing log for tests that assert on what a path logs and at which level.

use tempfile::TempDir;

/// A directory of its own under the OS temp dir, named `efference-<label>-` and a random
/// suffix, that is removed when the returned guard drops, a panicking test's included.
/// The directory is created before the name is returned and a taken name is retried, so
/// two tests never hold the same one. The guard has to live as long as anything the test
/// opens inside it, such as a database.
pub(crate) fn temp_dir(label: &str) -> TempDir {
    TempDir::with_prefix(format!("efference-{label}-")).expect("a scratch directory")
}

/// One capturing logger serves every open [`Capture`]: each record the `log` macros emit
/// goes to all of them. Tests run in parallel in one process, so records from other tests
/// interleave — scope a capture's assertions on a marker unique to the scenario (a model
/// name, a generation id, text in a scripted body) rather than asserting over whole
/// captures, and note that dropping a capture deregisters it: only records logged while
/// it is open appear.
pub(crate) struct Capture(std::sync::Arc<std::sync::Mutex<Vec<Record>>>);

impl Capture {
    /// Records logged since this capture opened.
    pub(crate) fn records(&self) -> Vec<Record> {
        self.0.lock().unwrap().clone()
    }
}

impl Drop for Capture {
    /// Closing the capture removes it from the process-wide logger, so with no capture
    /// open a record is neither formatted nor stored — the logger's cost between
    /// captures is the level check and one lock.
    fn drop(&mut self) {
        if let Some(sinks) = SINKS.get() {
            sinks
                .lock()
                .unwrap()
                .retain(|sink| !std::sync::Arc::ptr_eq(sink, &self.0));
        }
    }
}

/// A captured log record with the parts an assertion reads.
#[derive(Clone, Debug)]
pub(crate) struct Record {
    pub(crate) level: log::Level,
    pub(crate) message: String,
}

/// One open capture's record list, shared with the process-wide logger.
type Sink = std::sync::Arc<std::sync::Mutex<Vec<Record>>>;

static SINKS: std::sync::OnceLock<std::sync::Mutex<Vec<Sink>>> = std::sync::OnceLock::new();

struct CapturingLogger;

impl log::Log for CapturingLogger {
    fn enabled(&self, _metadata: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let Some(sinks) = SINKS.get() else { return };
        let sinks = sinks.lock().unwrap();
        if sinks.is_empty() {
            // No capture open: nothing to format and nothing to store.
            return;
        }
        let captured = Record {
            level: record.level(),
            message: format!("{}", record.args()),
        };
        for sink in sinks.iter() {
            sink.lock().unwrap().push(captured.clone());
        }
    }

    fn flush(&self) {}
}

/// Open a capture: everything logged until it drops also appears in [`records`](Capture::records),
/// and the process-wide log level is raised so filtered levels still arrive.
pub(crate) fn capture() -> Capture {
    let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    SINKS
        .get_or_init(|| std::sync::Mutex::new(Vec::new()))
        .lock()
        .unwrap()
        .push(sink.clone());
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        // A failed install means another logger already owns the process, so no record
        // is sent to any capture — a test asserting on them would then hang or pass
        // vacuously, so refuse loudly instead of collecting nothing.
        log::set_boxed_logger(Box::new(CapturingLogger)).unwrap_or_else(|e| {
            panic!(
                "another logger already owns the process log ({e}) \
                 — capture cannot forward records"
            )
        });
        // Raised for the process's lifetime: lowering it back between captures risks
        // stranding a later capture below a level its scenario logs at. Between
        // captures the cost sits in CapturingLogger::log, which formats and stores
        // nothing while no sink is open.
        log::set_max_level(log::LevelFilter::Trace);
    });
    Capture(sink)
}
