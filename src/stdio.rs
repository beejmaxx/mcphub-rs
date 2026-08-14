//! Bounded stdio transport and explicit child-process ownership.

use std::{
    io,
    process::{ExitStatus, Stdio},
    sync::Arc,
    time::Duration,
};

use futures::{SinkExt, StreamExt};
use rmcp::{
    RoleClient,
    service::{RxJsonRpcMessage, TxJsonRpcMessage},
    transport::{Transport, async_rw::JsonRpcMessageCodec},
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
    task::JoinHandle,
};
use tokio_util::codec::{FramedRead, FramedWrite};

type Reader = FramedRead<ChildStdout, JsonRpcMessageCodec<RxJsonRpcMessage<RoleClient>>>;
type Writer = FramedWrite<ChildStdin, JsonRpcMessageCodec<TxJsonRpcMessage<RoleClient>>>;

/// A newline-delimited MCP transport with a hard inbound frame limit.
pub(crate) struct BoundedChildTransport {
    reader: Reader,
    writer: Arc<Mutex<Option<Writer>>>,
}

impl BoundedChildTransport {
    pub(crate) fn spawn(
        command: &mut Command,
        max_frame_bytes: usize,
        max_stderr_bytes: u64,
    ) -> io::Result<(Self, OwnedChild)> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        command.process_group(0);

        let mut child = command.spawn()?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("child stdin was not piped"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("child stdout was not piped"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("child stderr was not piped"))?;

        // Never copy arbitrary child stderr into the gateway's logs. Keep
        // draining for the lifetime of the child so logging cannot block or
        // SIGPIPE an otherwise healthy upstream, while retaining only a
        // bounded prefix for future diagnostics.
        let stderr_task = tokio::spawn(async move {
            let capture_limit = usize::try_from(max_stderr_bytes).unwrap_or(usize::MAX);
            let mut captured = Vec::with_capacity(capture_limit.min(8 * 1024));
            let mut stderr = stderr;
            let mut buffer = [0_u8; 8 * 1024];
            loop {
                let read = match stderr.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                let remaining = capture_limit.saturating_sub(captured.len());
                captured.extend_from_slice(&buffer[..read.min(remaining)]);
            }
            captured
        });

        let reader = FramedRead::new(
            stdout,
            JsonRpcMessageCodec::new_with_max_length(max_frame_bytes),
        );
        let writer = FramedWrite::new(
            stdin,
            JsonRpcMessageCodec::new_with_max_length(max_frame_bytes),
        );

        Ok((
            Self {
                reader,
                writer: Arc::new(Mutex::new(Some(writer))),
            },
            OwnedChild {
                child,
                pid,
                stderr_task: Some(stderr_task),
            },
        ))
    }
}

impl Transport<RoleClient> for BoundedChildTransport {
    type Error = io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let writer = Arc::clone(&self.writer);
        async move {
            let mut writer = writer.lock().await;
            match writer.as_mut() {
                Some(writer) => writer.send(item).await.map_err(Into::into),
                None => Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "stdio transport is closed",
                )),
            }
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        match self.reader.next().await {
            Some(Ok(message)) => Some(message),
            Some(Err(error)) => {
                tracing::warn!(error_class = %error, "closing invalid upstream stdio transport");
                None
            }
            None => None,
        }
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        let mut writer = self.writer.lock().await;
        if let Some(mut framed) = writer.take() {
            framed.close().await.map_err(Into::into)
        } else {
            Ok(())
        }
    }
}

/// Owns the OS process independently from the MCP service task.
pub(crate) struct OwnedChild {
    child: Child,
    pid: Option<u32>,
    stderr_task: Option<JoinHandle<Vec<u8>>>,
}

impl OwnedChild {
    pub(crate) async fn shutdown(mut self) -> anyhow::Result<ExitStatus> {
        const GRACE: Duration = Duration::from_secs(1);

        // Signal the process group while its leader is still owned and
        // unreaped. Keeping the leader unreaped during the grace period makes
        // PID/PGID reuse impossible until group cleanup has completed.
        self.signal_group(false);
        tokio::time::sleep(GRACE).await;

        self.signal_group(true);
        match self.child.start_kill() {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {}
            Err(error) => return Err(error.into()),
        }
        // Group ownership has now been explicitly terminated. Disarm Drop
        // before reaping so it can never signal a subsequently reused PGID.
        self.pid = None;
        let status = match self.child.try_wait()? {
            Some(status) => status,
            None => tokio::time::timeout(GRACE, self.child.wait())
                .await
                .map_err(|_| anyhow::anyhow!("upstream child missed forced-kill deadline"))??,
        };
        self.finish_stderr().await;
        Ok(status)
    }

    #[cfg(unix)]
    fn signal_group(&self, force: bool) {
        use nix::{
            sys::signal::{Signal, killpg},
            unistd::Pid,
        };

        let Some(pid) = self.pid.and_then(|pid| i32::try_from(pid).ok()) else {
            return;
        };
        let signal = if force {
            Signal::SIGKILL
        } else {
            Signal::SIGTERM
        };
        if let Err(error) = killpg(Pid::from_raw(pid), signal)
            && error != nix::errno::Errno::ESRCH
        {
            tracing::warn!(error_class = %error, "failed to signal upstream process group");
        }
    }

    #[cfg(not(unix))]
    fn signal_group(&self, _force: bool) {}

    async fn finish_stderr(&mut self) {
        let Some(mut task) = self.stderr_task.take() else {
            return;
        };
        match tokio::time::timeout(Duration::from_secs(1), &mut task).await {
            Ok(Ok(captured)) => {
                tracing::debug!(
                    captured_stderr_bytes = captured.len(),
                    "finished draining upstream stderr"
                );
            }
            Ok(Err(error)) => {
                tracing::debug!(error_class = %error, "upstream stderr drain task failed");
            }
            Err(_) => {
                task.abort();
                let _ = task.await;
            }
        }
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        // Last-resort protection for task abortion or runtime teardown. Normal
        // paths use `shutdown`, which additionally waits and reaps.
        self.signal_group(true);
        let _ = self.child.start_kill();
        if let Some(task) = self.stderr_task.take() {
            task.abort();
        }
    }
}
