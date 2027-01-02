//! Performs the effects of the session on a Tokio runtime.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use europa_core::{
    Discovery, DiscoveryEnv, DiscoveryRequest, KernelError, KernelLaunch, Notebook, SpawnError,
};
use europa_kernel::{KernelClient, LocalKernel};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};
use tokio::task::{AbortHandle, JoinSet};

use crate::config;
use crate::driver::Event;
use crate::notebook_file::{Baseline, NotebookFile, ReadError, SaveError};
use crate::session::{Effect, FindError, Msg, Timer};

/// Finds a Python, starts its kernel and keeps the notebook file, so that tests
/// can stand in for all three.
pub(crate) trait Backend: Send + Sync + 'static {
    /// The kernel it starts.
    type Kernel: KernelClient + Send + Sync + 'static;

    /// Read the configuration and look for a Python.
    fn find(&self) -> impl Future<Output = Result<Discovery, FindError>> + Send;

    /// Start a kernel.
    fn start(
        &self,
        launch: KernelLaunch,
    ) -> impl Future<Output = Result<Self::Kernel, SpawnError>> + Send;

    /// See [`NotebookFile::check`]. May block the thread it is called from.
    fn check(&self, base: &Baseline) -> Result<Baseline, SaveError>;

    /// See [`NotebookFile::save`]. May block the thread it is called from.
    fn save(
        &self,
        notebook: &Notebook,
        base: &Baseline,
        overwrite: bool,
    ) -> Result<Baseline, SaveError>;

    /// See [`NotebookFile::read`]. May block the thread it is called from.
    fn read(&self) -> Result<(Notebook, Baseline), ReadError>;
}

/// Looks for a Python on this machine and runs its kernel here.
pub(crate) struct LocalBackend {
    /// The notebook file.
    pub(crate) file: NotebookFile,
    /// The configuration file, when there is a place for one.
    pub(crate) config: Option<PathBuf>,
}

impl LocalBackend {
    /// The backend of the notebook in `file`, reading the configuration file
    /// that the environment names.
    pub(crate) fn new(file: NotebookFile) -> Self {
        let config = config::path(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        );
        LocalBackend { file, config }
    }
}

impl Backend for LocalBackend {
    type Kernel = LocalKernel;

    async fn find(&self) -> Result<Discovery, FindError> {
        // Read for every search, so that a file fixed while Europa runs counts
        // from the next run request.
        let python = match &self.config {
            Some(path) => config::read(path).map_err(FindError::Config)?,
            None => None,
        };
        let env = DiscoveryEnv::from_vars(std::env::vars_os());
        let request = DiscoveryRequest::new(self.file.path().to_path_buf(), python, env);
        europa_kernel::discover_python(&request)
            .await
            .map_err(|error| FindError::Discovery {
                error,
                config: self.config.clone(),
            })
    }

    async fn start(&self, launch: KernelLaunch) -> Result<LocalKernel, SpawnError> {
        let (kernel, _info) = LocalKernel::spawn(launch).await?;
        Ok(kernel)
    }

    fn check(&self, base: &Baseline) -> Result<Baseline, SaveError> {
        self.file.check(base)
    }

    fn save(
        &self,
        notebook: &Notebook,
        base: &Baseline,
        overwrite: bool,
    ) -> Result<Baseline, SaveError> {
        self.file.save(notebook, base, overwrite)
    }

    fn read(&self) -> Result<(Notebook, Baseline), ReadError> {
        self.file.read()
    }
}

/// Where a started kernel is put. Each start makes a new one, so that a start
/// that was given up cannot put its kernel where a later one looks.
type Slot<K> = Arc<Mutex<Option<Arc<K>>>>;

/// Put `kernel` into `slot`, where the next send looks for it, and pass its
/// events on to `events`, numbered `heard`.
///
/// The start is reported only after this, so that the send it leads to reaches
/// this kernel.
fn place<K: KernelClient>(
    mut kernel: K,
    slot: &Slot<K>,
    events: UnboundedSender<(u64, Msg)>,
    heard: u64,
) {
    let messages = kernel.messages();
    *lock(slot) = Some(Arc::new(kernel));
    if let Some(messages) = messages {
        // The channel of a kernel blocks, so a thread of its own reads it and
        // ends with the kernel.
        std::thread::spawn(move || {
            for event in messages {
                if events.send((heard, Msg::Kernel(event))).is_err() {
                    break;
                }
            }
        });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Do `work` on a thread of its own, or on this one when no more can be made.
///
/// Cells that start many processes can use up the limit that they share with
/// Europa. `std::thread::spawn` panics then, which would lose the very results
/// that are to be saved.
fn apart<W: FnOnce() + Send + 'static>(work: W) {
    // Handed over once the thread is there, as one that cannot be made drops
    // what it was given.
    let (hand_over, handed) = std::sync::mpsc::channel::<W>();
    let thread = std::thread::Builder::new().spawn(move || {
        if let Ok(work) = handed.recv() {
            work();
        }
    });
    match thread {
        Ok(_) => {
            let _ = hand_over.send(work);
        }
        Err(_) => work(),
    }
}

/// Closes once the task holding the other end has ended, whether it ran to its
/// end or was aborted.
///
/// Tasks wait for each other with it rather than with a `JoinHandle`: aborting
/// a task that holds the handle of another would leave the other one running,
/// detached, with its hold on the kernel.
type Finished = watch::Receiver<()>;

/// Wait until the task of `finished` has ended.
async fn ended(mut finished: Finished) {
    while finished.changed().await.is_ok() {}
}

/// A task that can be stopped and waited for.
struct Pending {
    abort: AbortHandle,
    finished: Finished,
    /// A restart that interrupts the running cell first.
    interrupt: bool,
}

/// The send in progress.
struct Sending {
    /// Gives up a send that still waits for an interrupt. Taken once used, and
    /// the send is still waited for.
    give_up: Option<oneshot::Sender<()>>,
    finished: Finished,
}

/// Runs `work` in `tasks`.
fn spawn_in(tasks: &mut JoinSet<()>, work: impl Future<Output = ()> + Send + 'static) -> Pending {
    let (ending, finished) = watch::channel(());
    let abort = tasks.spawn(async move {
        // Dropped with the task, however it ends.
        let _ending = ending;
        work.await;
    });
    Pending {
        abort,
        finished,
        interrupt: false,
    }
}

/// Fills the kernel channel as the kernel in place would, for tests.
#[cfg(test)]
pub(crate) struct KernelSender {
    events: UnboundedSender<(u64, Msg)>,
    heard: u64,
}

#[cfg(test)]
impl KernelSender {
    pub(crate) fn send(&self, msg: Msg) -> Result<(), &'static str> {
        let sent = self.events.send((self.heard, msg));
        sent.map_err(|_| "the loop is gone")
    }
}

/// Runs effects in the background and sends their results back as events.
pub(crate) struct Runner<B: Backend> {
    backend: Arc<B>,
    events: UnboundedSender<Event>,
    /// The channel of what comes after the inputs: what the kernel says, and
    /// the times asked for, each numbered with the work that started the
    /// kernel it is about.
    kernel_events: UnboundedSender<(u64, Msg)>,
    /// The number of the latest search, start, restart or cancellation, whose
    /// result alone counts.
    work: u64,
    /// The work that started the kernel in place, whose events alone count.
    hears: Option<u64>,
    /// The number of the latest work on the notebook file, whose result alone
    /// counts. Apart from `work`, so that a start or a restart does not make
    /// the result of a save in progress stale.
    file: u64,
    /// The kernel that runs, in place before its start is reported.
    slot: Slot<B::Kernel>,
    /// Every task of the effects. Nothing else holds their handles.
    tasks: JoinSet<()>,
    /// The latest search, start or restart, which can have ended.
    starting: Option<Pending>,
    /// The send in progress.
    sending: Option<Sending>,
    /// The latest interrupt, until its reply and those before it arrived.
    interrupting: Option<Finished>,
    /// The time last asked for of each kind.
    still_running: Option<AbortHandle>,
    no_reply: Option<AbortHandle>,
    /// The kernels that were given up, until their tasks and they are gone.
    stopping: JoinSet<()>,
}

impl<B: Backend> Runner<B> {
    /// A runner that reports results on `events` and what the kernel says on
    /// `kernel_events`.
    pub(crate) fn new(
        backend: Arc<B>,
        events: UnboundedSender<Event>,
        kernel_events: UnboundedSender<(u64, Msg)>,
    ) -> Self {
        Runner {
            backend,
            events,
            kernel_events,
            work: 0,
            hears: None,
            file: 0,
            slot: Slot::default(),
            tasks: JoinSet::new(),
            starting: None,
            sending: None,
            interrupting: None,
            still_running: None,
            no_reply: None,
            stopping: JoinSet::new(),
        }
    }

    /// Give up every task and the kernel, which a task of their own stops and
    /// drops in the background.
    fn give_up(&mut self) {
        let mut tasks = std::mem::take(&mut self.tasks);
        let slot = std::mem::take(&mut self.slot);
        self.starting = None;
        self.sending = None;
        self.interrupting = None;
        self.still_running = None;
        self.no_reply = None;
        self.stopping.spawn(async move {
            // The tasks hold the kernel, and one of them can put it in place
            // as it ends.
            tasks.shutdown().await;
            // Dropped rather than shut down, which would give it the grace of
            // 5 seconds.
            let kernel = lock(&slot).take();
            drop(kernel);
        });
    }

    /// The number that a result has to bear to still count.
    pub(crate) fn work(&self) -> u64 {
        self.work
    }

    /// The number that a result about the notebook file has to bear to still
    /// count.
    pub(crate) fn file(&self) -> u64 {
        self.file
    }

    /// The number that an event of the kernel has to bear to still count.
    pub(crate) fn hears(&self) -> Option<u64> {
        self.hears
    }

    /// A sender of the kernel channel, for tests to fill it.
    #[cfg(test)]
    pub(crate) fn kernel_sender(&self) -> KernelSender {
        KernelSender {
            events: self.kernel_events.clone(),
            heard: self.hears.unwrap_or(self.work),
        }
    }

    /// Start the work of `effect` without waiting for it.
    pub(crate) fn run(&mut self, effect: Effect) {
        // A set keeps the output of a task that ended until it is taken.
        while self.tasks.try_join_next().is_some() {}
        while self.stopping.try_join_next().is_some() {}
        let events = self.events.clone();
        match effect {
            Effect::Find => {
                self.work += 1;
                let work = self.work;
                let backend = Arc::clone(&self.backend);
                self.starting = Some(spawn_in(&mut self.tasks, async move {
                    let found = backend.find().await;
                    let msg = Msg::Found(found);
                    let _ = events.send(Event::Done { work, msg });
                }));
            }
            Effect::Start(launch) => {
                self.give_up();
                self.work += 1;
                let work = self.work;
                self.hears = Some(work);
                let backend = Arc::clone(&self.backend);
                let slot = Arc::clone(&self.slot);
                let kernel_events = self.kernel_events.clone();
                self.starting = Some(spawn_in(&mut self.tasks, async move {
                    let started = backend.start(launch).await;
                    let started = started.map(|kernel| place(kernel, &slot, kernel_events, work));
                    let msg = Msg::Started(started);
                    let _ = events.send(Event::Done { work, msg });
                }));
            }
            Effect::Execute { code } => {
                let work = self.work;
                let kernel = lock(&self.slot).clone();
                // An interrupt that was answered holds nothing back.
                let interrupting = self
                    .interrupting
                    .clone()
                    .filter(|interrupt| interrupt.has_changed().is_ok());
                let (give_up, given_up) = oneshot::channel();
                let send = async move {
                    if let Some(interrupting) = interrupting {
                        // An interrupt in progress would stop this cell too,
                        // which was asked for after it. A restart or the end
                        // gives the send up instead, so that no cancelled cell
                        // runs after all. Only then: a send that has nothing to
                        // wait for has to go out before the end interrupts.
                        tokio::select! {
                            biased;
                            _ = given_up => return,
                            () = ended(interrupting) => {}
                        }
                    }
                    let sent = match kernel {
                        Some(kernel) => kernel.execute(&code).await,
                        None => Err(KernelError::Closed),
                    };
                    let msg = Msg::Sent(sent);
                    let _ = events.send(Event::Done { work, msg });
                };
                self.sending = Some(Sending {
                    give_up: Some(give_up),
                    finished: spawn_in(&mut self.tasks, send).finished,
                });
            }
            Effect::Interrupt => {
                let kernel = lock(&self.slot).clone();
                let before = self.interrupting.take();
                let interrupt = async move {
                    if let Some(kernel) = kernel {
                        // The reply changes nothing that the events of the
                        // kernel do not tell.
                        let _ = kernel.interrupt().await;
                    }
                    if let Some(before) = before {
                        ended(before).await;
                    }
                };
                self.interrupting = Some(spawn_in(&mut self.tasks, interrupt).finished);
            }
            Effect::Timer { timer, after } => {
                let kernel_events = self.kernel_events.clone();
                let heard = self.hears.unwrap_or(self.work);
                // Behind the events of the kernel, which are read after the
                // inputs: on the input channel, the time would pass a reply
                // that arrived before it.
                let time = async move {
                    tokio::time::sleep(after).await;
                    let _ = kernel_events.send((heard, Msg::Timer(timer)));
                };
                let asked = spawn_in(&mut self.tasks, time).abort;
                let slot = match timer {
                    Timer::StillRunning => &mut self.still_running,
                    Timer::NoReply => &mut self.no_reply,
                };
                if let Some(before) = slot.replace(asked) {
                    before.abort();
                }
            }
            // The window stays, and with it the number of its events.
            Effect::Restart { interrupt } => {
                self.work += 1;
                let work = self.work;
                let asked = [self.still_running.take(), self.no_reply.take()];
                for asked in asked.into_iter().flatten() {
                    asked.abort();
                }
                // A send that still waits for an interrupt is given up, and
                // one that went out is waited for, as when ending.
                let sent = self.sending.as_mut().map(|sending| {
                    if let Some(give_up) = sending.give_up.take() {
                        let _ = give_up.send(());
                    }
                    sending.finished.clone()
                });
                // What the old kernel was asked holds the new one back no more.
                self.interrupting = None;
                let kernel = lock(&self.slot).clone();
                let restart = async move {
                    if let Some(sent) = sent {
                        ended(sent).await;
                    }
                    let restarted = match kernel {
                        Some(kernel) => {
                            if interrupt {
                                // The kernel would otherwise wait out its grace
                                // for the cell. The reply is not waited for.
                                drop(kernel.interrupt());
                            }
                            kernel.restart().await.map(drop)
                        }
                        None => Err(KernelError::Closed),
                    };
                    // A success is told by the Restarted event, behind what the
                    // old kernel said.
                    if let Err(error) = restarted {
                        let msg = Msg::RestartFailed(error);
                        let _ = events.send(Event::Done { work, msg });
                    }
                };
                self.starting = Some(Pending {
                    interrupt,
                    ..spawn_in(&mut self.tasks, restart)
                });
            }
            Effect::Cancel => {
                self.work += 1;
                self.hears = None;
                self.give_up();
            }
            Effect::Check { base } => {
                self.on_file(move |backend| Msg::Saved(backend.check(&base)));
            }
            Effect::Save {
                notebook,
                base,
                overwrite,
            } => self.on_file(move |backend| Msg::Saved(backend.save(&notebook, &base, overwrite))),
            Effect::Reload => self.on_file(|backend| Msg::Reloaded(backend.read())),
            // The driver ends the loop on it and then stops the runner.
            Effect::Quit { .. } => {}
        }
    }

    /// Do `work` on the notebook file in the background, and report its
    /// message.
    fn on_file(&mut self, work: impl FnOnce(&B) -> Msg + Send + 'static) {
        self.file += 1;
        let number = self.file;
        let backend = Arc::clone(&self.backend);
        let events = self.events.clone();
        // Not a blocking task of the runtime, which waits for those when it is
        // dropped: a disk that does not answer would keep Europa from ending.
        apart(move || {
            let msg = work(&backend);
            let _ = events.send(Event::File { number, msg });
        });
    }

    /// Stop the work in progress and shut the kernel down, interrupting it
    /// first when `interrupt` is set. Work on the notebook file is not waited
    /// for.
    pub(crate) async fn stop(&mut self, mut interrupt: bool) {
        if let Some(starting) = self.starting.take() {
            // A restart that has not asked yet leaves the cell running. One
            // that did ask makes the kernel refuse the interrupt, which is no
            // harm.
            interrupt |= starting.interrupt && !starting.abort.is_finished();
            starting.abort.abort();
            // The search or the start is dropped, which stops the child it
            // runs, only once the task has ended.
            ended(starting.finished).await;
        }
        if let Some(mut sending) = self.sending.take() {
            // A send that waits for an interrupt is given up. One that went out
            // is waited for: the interrupt would otherwise be queued ahead of
            // the execute, and the cell that then starts would run until the
            // kernel is killed.
            if let Some(give_up) = sending.give_up.take() {
                let _ = give_up.send(());
            }
            ended(sending.finished).await;
        }
        let kernel = lock(&self.slot).take();
        if let Some(kernel) = kernel {
            if interrupt {
                // The call queues the request, whose reply is not waited for.
                drop(kernel.interrupt());
            }
            let _ = kernel.shutdown().await;
        }
        // What still waits holds the kernel, which dropping it releases.
        self.tasks.shutdown().await;
        // Kernels that were given up before have to be gone too.
        while self.stopping.join_next().await.is_some() {}
    }
}
