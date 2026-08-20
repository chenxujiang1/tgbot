use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, AppResult};

pub const DISK_RESERVE_BYTES: u64 = 16 * 1024 * 1024;
const PROGRESS_STEP_BYTES: u64 = 256 * 1024;

type ProgressCallback = dyn Fn(u64, u64) + Send + Sync;

#[derive(Clone)]
pub struct TransferControl {
    cancellation: CancellationToken,
    transferred: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    last_emitted: Arc<AtomicU64>,
    progress: Arc<ProgressCallback>,
}

impl TransferControl {
    pub fn new(
        cancellation: CancellationToken,
        progress: impl Fn(u64, u64) + Send + Sync + 'static,
    ) -> Self {
        Self {
            cancellation,
            transferred: Arc::new(AtomicU64::new(0)),
            total: Arc::new(AtomicU64::new(0)),
            last_emitted: Arc::new(AtomicU64::new(0)),
            progress: Arc::new(progress),
        }
    }

    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    pub fn transferred(&self) -> u64 {
        self.transferred.load(Ordering::Relaxed)
    }

    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    pub fn start(&self, total: u64) {
        self.transferred.store(0, Ordering::Relaxed);
        self.last_emitted.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
        (self.progress)(0, total);
    }

    pub fn advance(&self, bytes: u64, total: u64) {
        let transferred = self.transferred.fetch_add(bytes, Ordering::Relaxed) + bytes;
        let previous = self.last_emitted.load(Ordering::Relaxed);
        if (total > 0 && transferred >= total)
            || transferred.saturating_sub(previous) >= PROGRESS_STEP_BYTES
        {
            self.last_emitted.store(transferred, Ordering::Relaxed);
            (self.progress)(transferred, total);
        }
    }
}

pub fn ensure_available_space(path: &Path, required: u64) -> AppResult<()> {
    let volume_path = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let available = fs2::available_space(volume_path)?;
    if has_enough_space(available, required, DISK_RESERVE_BYTES) {
        Ok(())
    } else {
        Err(AppError::InsufficientDiskSpace {
            required: required.saturating_add(DISK_RESERVE_BYTES),
            available,
        })
    }
}

fn has_enough_space(available: u64, required: u64, reserve: u64) -> bool {
    required
        .checked_add(reserve)
        .is_some_and(|needed| available >= needed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_space_check_keeps_a_reserve_and_handles_overflow() {
        assert!(has_enough_space(30, 20, 10));
        assert!(!has_enough_space(29, 20, 10));
        assert!(!has_enough_space(u64::MAX, u64::MAX, 1));
    }

    #[test]
    fn progress_is_throttled_but_always_reports_completion() {
        let values = Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = values.clone();
        let control = TransferControl::new(CancellationToken::new(), move |done, total| {
            captured.lock().unwrap().push((done, total));
        });
        control.start(300_000);
        control.advance(100_000, 300_000);
        control.advance(100_000, 300_000);
        control.advance(100_000, 300_000);

        assert_eq!(
            *values.lock().unwrap(),
            vec![(0, 300_000), (300_000, 300_000)]
        );
    }
}
