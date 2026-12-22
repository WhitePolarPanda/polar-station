//! Application runtime policy. Platform adapters never choose Host shutdown.
use std::{future::Future, time::Duration};

pub fn run_standalone_runtime<F>(future: F) -> anyhow::Result<()>
where
    F: Future<Output = anyhow::Result<()>>,
{
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    // In debug builds the native Codex ClientRequest serializer and editor
    // dispatch stack exceed the default worker stack even on modelProvider/list.
    #[cfg(all(debug_assertions, feature = "codex-control"))]
    builder.thread_stack_size(8 * 1024 * 1024);
    let runtime = builder.enable_all().build()?;
    let result = runtime.block_on(future);
    // Host has already drained domain-owned children, or returned a cleanup
    // error. A platform consent call can still wait on a user indefinitely;
    // runtime disposal is not evidence that domain cleanup succeeded.
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}
