//! Window onto a running kernel.
//!
//! [`KernelClient`] is the window callers drive kernels through. Callers send
//! requests through it and read [`KernelEvent`] from the channel handed out by
//! [`KernelClient::messages`]. Every request method takes `&self`, so a
//! restart in progress can still be asked about and answered with
//! [`KernelError::Restarting`].

use std::future::Future;

use europa_core::{KernelError, KernelEvent, KernelInfo, MsgId};

/// Window onto a running kernel.
///
/// The trait carries no data types of its own; every value crossing it is a
/// core type or a standard library type. Implementations keep their sockets
/// and child processes private and report everything as [`KernelEvent`].
pub trait KernelClient {
    /// Ask for the kernel description.
    ///
    /// Sends `kernel_info_request` on the shell channel and waits for the
    /// reply up to the launch `request_timeout`. Returns the reply content.
    fn kernel_info(&self) -> impl Future<Output = Result<KernelInfo, KernelError>> + Send;

    /// Run code and return the request id without waiting for results.
    ///
    /// Results arrive on the [`KernelClient::messages`] channel as events
    /// carrying this id as their parent.
    fn execute(&self, code: &str) -> impl Future<Output = Result<MsgId, KernelError>> + Send;

    /// Interrupt the running execution.
    ///
    /// Sends `interrupt_request` on the control channel. When no reply comes
    /// within the launch `interrupt_wait` and the run that was unfinished at
    /// this call still is, the process group of the kernel gets `SIGINT`,
    /// which also reaches a kernel whose extension holds the GIL and an
    /// `ipykernel` that does not know the request. A run is finished once its
    /// `execute_reply` or its `status: idle` arrived.
    ///
    /// `Ok` means that the kernel answered the request, or was signalled and
    /// is past it: the request stays with the kernel and may interrupt once
    /// more when its control thread gets to it, so after a signal this returns
    /// when that late reply arrives, even while the run goes on, or else
    /// `interrupt_wait` after the run has finished.
    ///
    /// Without a reply this fails with [`KernelError::Timeout`], and sends no
    /// signal, when there was no unfinished run or it finished within
    /// `interrupt_wait`. The kernel keeps running in every case but the rare
    /// ones where the signal ends it, which fails this with
    /// [`KernelError::Dead`].
    ///
    /// Only the latest run is known here. Code sent before this has returned
    /// takes the place of the run to interrupt, which then gets no signal.
    fn interrupt(&self) -> impl Future<Output = Result<(), KernelError>> + Send;

    /// Stop the kernel and start it again with the same launch arguments.
    ///
    /// Emits [`KernelEvent::Restarted`] with the new kernel description and
    /// returns the same value. Messages from the old kernel are dropped once
    /// the restart begins, so runs in flight get no reply or idle status,
    /// and `kernel_info` or `interrupt` calls still waiting fail with
    /// [`KernelError::Restarting`]. Requests made while restarting fail the
    /// same way instead of queueing, except `shutdown`, which cancels the
    /// restart so that it returns [`KernelError::Closed`]. On failure it
    /// returns [`KernelError::Spawn`] and leaves the kernel dead until the
    /// next restart. A failed restart sends neither [`KernelEvent::Died`]
    /// nor [`KernelEvent::Restarted`].
    fn restart(&self) -> impl Future<Output = Result<KernelInfo, KernelError>> + Send;

    /// Ask the kernel to exit and wait until it is gone.
    ///
    /// Sends `shutdown_request` on the control channel. If the child still
    /// runs past the launch `shutdown_grace`, it sends `SIGKILL` to the
    /// process group and waits up to five more seconds; it returns `Ok`
    /// after that even if the child has not ended. During a restart it
    /// cancels the restart and kills whichever child the restart holds,
    /// with the same wait. A dead kernel gets no request and is only
    /// cleaned up. A second call succeeds without doing anything.
    fn shutdown(&self) -> impl Future<Output = Result<(), KernelError>> + Send;

    /// Take the event channel, only the first call returns `Some`.
    ///
    /// Iopub and shell events arrive in the order they were received. The
    /// channel is unbounded, so unread events are kept without blocking the
    /// receiver task.
    ///
    /// [`KernelEvent::Unresponsive`] comes once when the process still runs but
    /// has not echoed a heartbeat ping for the launch `heartbeat_timeout`, as
    /// when the whole process is stopped, and [`KernelEvent::Responsive`] once
    /// it echoes again. A cell that computes, even while it holds the GIL,
    /// does not make the kernel silent.
    fn messages(&mut self) -> Option<std::sync::mpsc::Receiver<KernelEvent>>;
}
