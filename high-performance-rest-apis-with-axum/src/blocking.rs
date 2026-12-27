use tokio::task::JoinError;

/// Runs a blocking or CPU-bound closure on Tokio's blocking thread pool so it
/// does not stall async worker threads.
pub async fn run_blocking<F, R>(f: F) -> Result<R, JoinError>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    tokio::task::spawn_blocking(f).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_work_on_blocking_pool() {
        let result = run_blocking(|| 2 + 2).await.unwrap();
        assert_eq!(result, 4);
    }
}
