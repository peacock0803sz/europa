//! A backend and kernels that follow a script, so that the loop can be tested
//! without Python or a terminal.

use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use europa_core::{
    Discovery, KernelError, KernelEvent, KernelInfo, KernelLaunch, LanguageInfo, MsgId, Notebook,
    SpawnError,
};
use europa_kernel::KernelClient;
use ratatui::crossterm::event::{Event as TerminalEvent, KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::driver::{Driver, Event, Turn};
use crate::notebook_file::{Baseline, NotebookFile, ReadError, SaveError};
use crate::runner::Backend;
use crate::session::FindError;
use crate::tests::common;

/// What the doubles did, in order.
pub(crate) type Log = Arc<Mutex<Vec<String>>>;

/// The entries of `log` so far.
pub(crate) fn entries(log: &Log) -> Vec<String> {
    log.lock().expect("log").clone()
}

fn record(log: &Log, entry: &str) {
    log.lock().expect("log").push(entry.to_owned());
}

/// A gate that holds a future until the test opens it with `add_permits`.
pub(crate) fn gate() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(0))
}

async fn pass(gate: &Option<Arc<Semaphore>>) {
    if let Some(gate) = gate {
        gate.acquire().await.expect("open gate").forget();
    }
}

/// Records `what` when the future holding it is dropped before its end.
struct DropNote {
    log: Log,
    what: &'static str,
    done: bool,
}

impl Drop for DropNote {
    fn drop(&mut self) {
        if !self.done {
            record(&self.log, self.what);
        }
    }
}

/// Answers searches and starts with the scripted results, in order.
pub(crate) struct ScriptedBackend {
    /// What the doubles do, shared with the kernels.
    pub(crate) log: Log,
    /// Results of the searches to come.
    finds: Mutex<VecDeque<Result<Discovery, FindError>>>,
    /// Results of the starts to come.
    starts: Mutex<VecDeque<Result<ScriptedKernel, SpawnError>>>,
    /// Held before each search result.
    pub(crate) find_gate: Option<Arc<Semaphore>>,
    /// Held before each start result.
    pub(crate) start_gate: Option<Arc<Semaphore>>,
    /// Results of the checks and saves to come.
    saves: Mutex<VecDeque<Result<Baseline, SaveError>>>,
    /// Held before each of them until the test sends a value, as a disk that
    /// does not answer would.
    pub(crate) save_gate: Option<Mutex<mpsc::Receiver<()>>>,
    /// Results of the reads to come.
    reads: Mutex<VecDeque<Result<(Notebook, Baseline), ReadError>>>,
    /// Held before each of them until the test sends a value.
    pub(crate) read_gate: Option<Mutex<mpsc::Receiver<()>>>,
    /// A file to check, save and read in place of the scripted results.
    pub(crate) file: Option<NotebookFile>,
}

impl ScriptedBackend {
    /// A backend with nothing scripted yet, writing to `log`.
    pub(crate) fn new(log: &Log) -> Self {
        ScriptedBackend {
            log: Arc::clone(log),
            finds: Mutex::default(),
            starts: Mutex::default(),
            find_gate: None,
            start_gate: None,
            saves: Mutex::default(),
            save_gate: None,
            reads: Mutex::default(),
            read_gate: None,
            file: None,
        }
    }

    /// Add the result of the next search.
    pub(crate) fn finds(self, result: Result<Discovery, FindError>) -> Self {
        self.finds.lock().expect("finds").push_back(result);
        self
    }

    /// Add the result of the next start.
    pub(crate) fn starts(self, result: Result<ScriptedKernel, SpawnError>) -> Self {
        self.starts.lock().expect("starts").push_back(result);
        self
    }

    /// Add the result of the next check or save.
    pub(crate) fn saves(self, result: Result<Baseline, SaveError>) -> Self {
        self.saves.lock().expect("saves").push_back(result);
        self
    }

    /// Add the result of the next read.
    pub(crate) fn reads(self, result: Result<(Notebook, Baseline), ReadError>) -> Self {
        self.reads.lock().expect("reads").push_back(result);
        self
    }

    /// The result of the next check or save.
    fn next_save(&self) -> Result<Baseline, SaveError> {
        let next = self.saves.lock().expect("saves").pop_front();
        next.expect("a scripted save")
    }
}

/// Wait for a value from the test, or for its end to be dropped.
fn wait(gate: &Option<Mutex<mpsc::Receiver<()>>>) {
    if let Some(gate) = gate {
        let _ = gate.lock().expect("gate").recv();
    }
}

impl Backend for ScriptedBackend {
    type Kernel = ScriptedKernel;

    async fn find(&self) -> Result<Discovery, FindError> {
        let mut note = DropNote {
            log: Arc::clone(&self.log),
            what: "find dropped",
            done: false,
        };
        record(&self.log, "find");
        pass(&self.find_gate).await;
        note.done = true;
        let next = self.finds.lock().expect("finds").pop_front();
        next.expect("a scripted search")
    }

    async fn start(&self, _: KernelLaunch) -> Result<ScriptedKernel, SpawnError> {
        let mut note = DropNote {
            log: Arc::clone(&self.log),
            what: "start dropped",
            done: false,
        };
        record(&self.log, "start");
        pass(&self.start_gate).await;
        note.done = true;
        let next = self.starts.lock().expect("starts").pop_front();
        next.expect("a scripted start")
    }

    fn check(&self, base: &Baseline) -> Result<Baseline, SaveError> {
        record(&self.log, "check");
        wait(&self.save_gate);
        match &self.file {
            Some(file) => file.check(base),
            None => self.next_save(),
        }
    }

    fn save(
        &self,
        notebook: &Notebook,
        base: &Baseline,
        overwrite: bool,
    ) -> Result<Baseline, SaveError> {
        record(&self.log, "save");
        wait(&self.save_gate);
        match &self.file {
            Some(file) => file.save(notebook, base, overwrite),
            None => self.next_save(),
        }
    }

    fn read(&self) -> Result<(Notebook, Baseline), ReadError> {
        record(&self.log, "read");
        wait(&self.read_gate);
        if let Some(file) = &self.file {
            return file.read();
        }
        let next = self.reads.lock().expect("reads").pop_front();
        next.expect("a scripted read")
    }
}

/// The description of a restarted kernel.
pub(crate) fn info() -> KernelInfo {
    KernelInfo {
        protocol_version: "5.4".to_owned(),
        implementation: "ipython".to_owned(),
        implementation_version: "9.0".to_owned(),
        language: LanguageInfo {
            name: "python".to_owned(),
            version: "3.14".to_owned(),
            file_extension: None,
        },
        banner: String::new(),
    }
}

/// A kernel whose runs report scripted events.
pub(crate) struct ScriptedKernel {
    log: Log,
    /// The message id and the events of each run to come.
    scripts: Mutex<VecDeque<(MsgId, Vec<KernelEvent>)>>,
    sender: mpsc::Sender<KernelEvent>,
    receiver: Mutex<Option<mpsc::Receiver<KernelEvent>>>,
    /// Held before each send is taken.
    pub(crate) execute_gate: Option<Arc<Semaphore>>,
    /// Held before the interrupts to come are answered, one for each. One
    /// without a gate is never answered.
    pub(crate) interrupt_gates: Mutex<VecDeque<Arc<Semaphore>>>,
    /// Results of the restarts to come.
    pub(crate) restarts: Mutex<VecDeque<Result<(), SpawnError>>>,
    /// Held before each restart ends.
    pub(crate) restart_gate: Option<Arc<Semaphore>>,
    /// Held before the shutdown ends.
    pub(crate) shutdown_gate: Option<Arc<Semaphore>>,
    /// How long handing over the events takes, while the kernel is put in
    /// place.
    pub(crate) messages_take: Duration,
}

impl ScriptedKernel {
    /// A kernel with these runs, and a sender for events of its own.
    pub(crate) fn new(
        log: &Log,
        runs: Vec<(&str, Vec<KernelEvent>)>,
    ) -> (Self, mpsc::Sender<KernelEvent>) {
        let (sender, receiver) = mpsc::channel();
        let scripts = runs
            .into_iter()
            .map(|(id, events)| (MsgId::new(id), events))
            .collect();
        let kernel = ScriptedKernel {
            log: Arc::clone(log),
            scripts: Mutex::new(scripts),
            sender: sender.clone(),
            receiver: Mutex::new(Some(receiver)),
            execute_gate: None,
            interrupt_gates: Mutex::default(),
            restarts: Mutex::default(),
            restart_gate: None,
            shutdown_gate: None,
            messages_take: Duration::ZERO,
        };
        (kernel, sender)
    }
}

impl Drop for ScriptedKernel {
    fn drop(&mut self) {
        record(&self.log, "kernel dropped");
    }
}

impl KernelClient for ScriptedKernel {
    async fn kernel_info(&self) -> Result<KernelInfo, KernelError> {
        Err(KernelError::Closed)
    }

    async fn execute(&self, code: &str) -> Result<MsgId, KernelError> {
        pass(&self.execute_gate).await;
        record(&self.log, &format!("execute {code}"));
        let next = self.scripts.lock().expect("scripts").pop_front();
        let (id, events) = next.expect("a scripted run");
        for event in events {
            let _ = self.sender.send(event);
        }
        Ok(id)
    }

    // Recorded when called, as a local kernel queues its request then.
    fn interrupt(&self) -> impl Future<Output = Result<(), KernelError>> + Send {
        record(&self.log, "interrupt");
        let gate = self.interrupt_gates.lock().expect("gates").pop_front();
        async move {
            if gate.is_none() {
                std::future::pending::<()>().await;
            }
            pass(&gate).await;
            Ok(())
        }
    }

    // Recorded when called, as a local kernel queues its request then. A
    // success reports the new kernel on its channel before it answers.
    fn restart(&self) -> impl Future<Output = Result<KernelInfo, KernelError>> + Send {
        record(&self.log, "restart");
        let gate = self.restart_gate.clone();
        let next = self.restarts.lock().expect("restarts").pop_front();
        let sender = self.sender.clone();
        async move {
            pass(&gate).await;
            match next.expect("a scripted restart") {
                Ok(()) => {
                    let info = info();
                    let _ = sender.send(KernelEvent::Restarted { info: info.clone() });
                    Ok(info)
                }
                Err(error) => Err(KernelError::Spawn(error)),
            }
        }
    }

    async fn shutdown(&self) -> Result<(), KernelError> {
        pass(&self.shutdown_gate).await;
        record(&self.log, "shutdown");
        Ok(())
    }

    fn messages(&mut self) -> Option<mpsc::Receiver<KernelEvent>> {
        std::thread::sleep(self.messages_take);
        self.receiver.get_mut().expect("receiver").take()
    }
}

/// A driver for `notebook` on a terminal of 80 by 24 lines.
pub(crate) fn driver(
    notebook: Notebook,
    backend: Arc<ScriptedBackend>,
) -> (Driver<ScriptedBackend>, UnboundedSender<Event>) {
    driver_from(notebook, common::base(), backend)
}

/// A driver for `notebook`, read when its file was `base`, on a terminal of 80
/// by 24 lines.
pub(crate) fn driver_from(
    notebook: Notebook,
    base: Baseline,
    backend: Arc<ScriptedBackend>,
) -> (Driver<ScriptedBackend>, UnboundedSender<Event>) {
    let (mut session, _) = common::session(notebook, 80, 24);
    session.base = base;
    Driver::new(session, backend, common::halfblocks())
}

/// Run turns until a frame satisfies `done`, returning the rows of every frame
/// drawn on the way. Each frame is drawn as the application draws it.
pub(crate) async fn frames_until<B: Backend>(
    driver: &mut Driver<B>,
    done: impl Fn(&[String]) -> bool,
) -> Vec<Vec<String>> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut frames: Vec<Vec<String>> = Vec::new();
    loop {
        assert!(
            Instant::now() < deadline,
            "no such frame: {:?}",
            frames.last()
        );
        let turn = tokio::time::timeout_at(deadline, driver.turn()).await;
        common::assert_invariants(driver.session());
        match turn.unwrap_or_else(|_| panic!("no such frame: {:?}", frames.last())) {
            Turn::Draw => {
                let (screen, images) = driver.parts();
                let rows = common::rows_with(&screen, images);
                driver.drew(Instant::now());
                let found = done(&rows);
                frames.push(rows);
                if found {
                    return frames;
                }
            }
            Turn::Wait => {}
            turn => panic!("{turn:?} before the frame: {:?}", frames.last()),
        }
    }
}

/// A directory of its own for the test `name`, emptied.
pub(crate) fn case_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("europa-tui-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create");
    dir
}

/// Send the key `c` to a driver, as the terminal would.
pub(crate) fn press(input: &UnboundedSender<Event>, c: char) {
    let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    let event = Event::Terminal(TerminalEvent::Key(key));
    input.send(event).expect("the driver reads");
}

/// The status line of the frame `rows`.
pub(crate) fn status(rows: &[String]) -> &str {
    rows.last().expect("a status line")
}

/// The border line of the cell `number`, or nothing while it does not show.
pub(crate) fn border(rows: &[String], number: usize) -> &str {
    let mark = format!(" {number} ");
    let found = rows.iter().find(|row| {
        (row.starts_with("==") || row.starts_with(">>")) && row[2..].starts_with(&mark)
    });
    found.map_or("", String::as_str)
}

/// Whether a line of the frame `rows` is exactly `line`.
pub(crate) fn shows(rows: &[String], line: &str) -> bool {
    rows.iter().any(|row| row.trim_end() == line)
}

/// Let the tasks run until `entry` is in `log`.
pub(crate) async fn reached(log: &Log, entry: &str) {
    let found = async {
        while !entries(log).iter().any(|done| done == entry) {
            tokio::task::yield_now().await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(5), found).await;
    waited.unwrap_or_else(|_| panic!("no {entry}: {:?}", entries(log)));
}
