//! Performs the effects of the session on a Tokio runtime.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use europa_core::{
    Discovery, DiscoveryEnv, DiscoveryRequest, KernelError, KernelLaunch, SpawnError,
};
use europa_kernel::{KernelClient, LocalKernel};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};
use tokio::task::{AbortHandle, JoinSet};

use crate::config;
use crate::driver::Event;
use crate::session::{Effect, FindError, Msg, Timer};

/// Finds a Python and starts its kernel, so that tests can stand in for both.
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
}

/// Looks for a Python on this machine and runs its kernel here.
pub(crate) struct LocalBackend {
    /// Absolute path of the notebook.
    pub(crate) notebook: PathBuf,
    /// The configuration file, when there is a place for one.
    pub(crate) config: Option<PathBuf>,
}

impl LocalBackend {
    /// The backend of the notebook at the absolute path `notebook`, reading the
    /// configuration file that the environment names.
    pub(crate) fn new(notebook: PathBuf) -> Self {
        let config = config::path(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        );
        LocalBackend { notebook, config }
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
        let request = DiscoveryRequest::new(self.notebook.clone(), python, env);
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
}

/// Put `kernel` where the next send looks for it, in place of any other, and
/// pass its events on to `events`.
///
/// The start is reported only after this, so that the send it leads to reaches
/// this kernel.
fn place<K: KernelClient>(
    mut kernel: K,
    slot: &Mutex<Option<Arc<K>>>,
    events: UnboundedSender<Msg>,
) {
    let messages = kernel.messages();
    let old = lock(slot).replace(Arc::new(kernel));
    // Dropping a kernel kills its process, which no lock needs to wait for.
    drop(old);
    if let Some(messages) = messages {
        // The channel of a kernel blocks, so a thread of its own reads it and
        // ends with the kernel.
        std::thread::spawn(move || {
            for event in messages {
                if events.send(Msg::Kernel(event)).is_err() {
                    break;
                }
            }
        });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
    Pending { abort, finished }
}

/// Runs effects in the background and sends their results back as events.
pub(crate) struct Runner<B: Backend> {
    backend: Arc<B>,
    events: UnboundedSender<Event>,
    /// The channel of what comes after the inputs: what the kernel says.
    kernel_events: UnboundedSender<Msg>,
    /// The kernel that runs, in place before its start is reported.
    kernel: Arc<Mutex<Option<Arc<B::Kernel>>>>,
    /// Every task of the effects. Nothing else holds their handles.
    tasks: JoinSet<()>,
    /// The search or the start in progress.
    starting: Option<Pending>,
    /// The send in progress.
    sending: Option<Sending>,
    /// The latest interrupt, until its reply and those before it arrived.
    interrupting: Option<Finished>,
    /// The time last asked for of each kind.
    still_running: Option<AbortHandle>,
    no_reply: Option<AbortHandle>,
}

impl<B: Backend> Runner<B> {
    /// A runner that reports results on `events` and what the kernel says on
    /// `kernel_events`.
    pub(crate) fn new(
        backend: Arc<B>,
        events: UnboundedSender<Event>,
        kernel_events: UnboundedSender<Msg>,
    ) -> Self {
        Runner {
            backend,
            events,
            kernel_events,
            kernel: Arc::new(Mutex::new(None)),
            tasks: JoinSet::new(),
            starting: None,
            sending: None,
            interrupting: None,
            still_running: None,
            no_reply: None,
        }
    }

    /// A sender of the kernel channel, for tests to fill it.
    #[cfg(test)]
    pub(crate) fn kernel_sender(&self) -> UnboundedSender<Msg> {
        self.kernel_events.clone()
    }

    /// Start the work of `effect` without waiting for it.
    pub(crate) fn run(&mut self, effect: Effect) {
        // The set keeps the output of a task that ended until it is taken.
        while self.tasks.try_join_next().is_some() {}
        let events = self.events.clone();
        match effect {
            Effect::Find => {
                let backend = Arc::clone(&self.backend);
                self.starting = Some(spawn_in(&mut self.tasks, async move {
                    let found = backend.find().await;
                    let _ = events.send(Event::Done(Msg::Found(found)));
                }));
            }
            Effect::Start(launch) => {
                let backend = Arc::clone(&self.backend);
                let slot = Arc::clone(&self.kernel);
                let kernel_events = self.kernel_events.clone();
                self.starting = Some(spawn_in(&mut self.tasks, async move {
                    let started = backend.start(launch).await;
                    let started = started.map(|kernel| place(kernel, &slot, kernel_events));
                    let _ = events.send(Event::Done(Msg::Started(started)));
                }));
            }
            Effect::Execute { code } => {
                let kernel = lock(&self.kernel).clone();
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
                    let _ = events.send(Event::Done(Msg::Sent(sent)));
                };
                self.sending = Some(Sending {
                    give_up: Some(give_up),
                    finished: spawn_in(&mut self.tasks, send).finished,
                });
            }
            Effect::Interrupt => {
                let kernel = lock(&self.kernel).clone();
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
                // Behind the events of the kernel, which are read after the
                // inputs: on the input channel, the time would pass a reply
                // that arrived before it.
                let time = async move {
                    tokio::time::sleep(after).await;
                    let _ = kernel_events.send(Msg::Timer(timer));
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
            Effect::Restart { .. } | Effect::Cancel => todo!(),
            // The driver ends the loop on it and then stops the runner.
            Effect::Quit { .. } => {}
        }
    }

    /// Stop the work in progress and shut the kernel down, interrupting it
    /// first when `interrupt` is set.
    pub(crate) async fn stop(&mut self, interrupt: bool) {
        if let Some(starting) = self.starting.take() {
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
        let kernel = lock(&self.kernel).take();
        if let Some(kernel) = kernel {
            if interrupt {
                // The call queues the request, whose reply is not waited for.
                drop(kernel.interrupt());
            }
            let _ = kernel.shutdown().await;
        }
        // What still waits holds the kernel, which dropping it releases.
        self.tasks.shutdown().await;
    }
}
