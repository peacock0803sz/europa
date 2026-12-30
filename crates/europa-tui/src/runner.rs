//! Performs the effects of the session on a Tokio runtime.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use europa_core::{
    Discovery, DiscoveryEnv, DiscoveryRequest, KernelEvent, KernelLaunch, SpawnError,
};
use europa_kernel::{KernelClient, LocalKernel};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

use crate::config;
use crate::driver::Event;
use crate::session::{Effect, FindError};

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
        let _ = launch;
        todo!()
    }
}

/// Runs effects in the background and sends their results back as events.
pub(crate) struct Runner<B: Backend> {
    backend: Arc<B>,
    events: UnboundedSender<Event>,
    kernel_events: UnboundedSender<KernelEvent>,
    /// The kernel that runs, in place before its start is reported.
    kernel: Arc<Mutex<Option<Arc<B::Kernel>>>>,
    /// The search or the start in progress.
    starting: Option<JoinHandle<()>>,
    /// The send in progress.
    sending: Option<JoinHandle<()>>,
}

impl<B: Backend> Runner<B> {
    /// A runner that reports results on `events` and what the kernel says on
    /// `kernel_events`.
    pub(crate) fn new(
        backend: Arc<B>,
        events: UnboundedSender<Event>,
        kernel_events: UnboundedSender<KernelEvent>,
    ) -> Self {
        Runner {
            backend,
            events,
            kernel_events,
            kernel: Arc::new(Mutex::new(None)),
            starting: None,
            sending: None,
        }
    }

    /// Start the work of `effect` without waiting for it.
    pub(crate) fn run(&mut self, effect: Effect) {
        let _ = effect;
        todo!()
    }

    /// Stop the work in progress and shut the kernel down, interrupting it
    /// first when `interrupt` is set.
    pub(crate) async fn stop(&mut self, interrupt: bool) {
        let _ = interrupt;
        todo!()
    }
}
