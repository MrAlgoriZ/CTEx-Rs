//! Shared console progress reporting.
//!
//! Multiple cycles run concurrently (one per symbol), so independent progress
//! bars would fight over the same terminal and overwrite each other. Every
//! bar is therefore attached to one process-wide [`MultiProgress`], which
//! arbitrates the drawing and keeps all bars visible simultaneously.
//!
//! [`ProgressGuard`] additionally guarantees cleanup: an early error return
//! from a cycle can never leave a half-drawn bar behind.

use std::sync::LazyLock;
use std::time::Duration;

use indicatif::{MultiProgress, ProgressBar, ProgressStyle};

/// The single progress drawer shared by every cycle in this process.
static MULTI_PROGRESS: LazyLock<MultiProgress> = LazyLock::new(MultiProgress::new);

/// An owned progress bar that clears itself when it goes out of scope.
pub struct ProgressGuard {
    bar: ProgressBar,
}

impl ProgressGuard {
    /// Registers a new bar for `total` steps under the given prefix.
    pub fn new(total: u64, prefix: impl Into<String>) -> Self {
        let bar = MULTI_PROGRESS.add(ProgressBar::new(total));
        bar.set_style(
            ProgressStyle::with_template(
                "{prefix} [{bar:40}] {pos}/{len} ({percent}%) ETA {eta_precise}",
            )
            .expect("progress template must be valid")
            .progress_chars("=> "),
        );
        bar.set_prefix(prefix.into());
        bar.enable_steady_tick(Duration::from_millis(250));
        Self { bar }
    }

    pub fn bar(&self) -> &ProgressBar {
        &self.bar
    }

    /// Current position of the bar.
    pub fn position(&self) -> u64 {
        self.bar.position()
    }

    /// Marks the bar as completed and removes it from the display.
    ///
    /// Dropping the guard has the same effect, so error paths stay clean even
    /// without an explicit call.
    pub fn finish(self) {
        self.bar.finish_and_clear();
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        self.bar.finish_and_clear();
    }
}

/// Returns `true` exactly once per 10% milestone of `position / total`.
///
/// Used for periodic progress logging so long-running backtests leave a
/// readable trail in the log even when nobody watches the console.
pub fn milestone_crossed(position: u64, total: u64, last_milestone: &mut u64) -> bool {
    if total == 0 {
        return false;
    }

    let milestone = position.saturating_mul(10) / total;
    if milestone > *last_milestone {
        *last_milestone = milestone;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn milestones_fire_once_per_decile() {
        let mut last = 0u64;

        // Early positions inside the first decile do not fire.
        assert!(!milestone_crossed(5, 100, &mut last));
        assert!(!milestone_crossed(9, 100, &mut last));

        // Crossing 10% fires exactly once...
        assert!(milestone_crossed(10, 100, &mut last));
        assert!(!milestone_crossed(15, 100, &mut last));

        // ...and every following decile fires again.
        assert!(milestone_crossed(50, 100, &mut last));
        assert!(milestone_crossed(90, 100, &mut last));
        assert!(!milestone_crossed(95, 100, &mut last));
    }

    #[test]
    fn out_of_order_positions_never_regress_or_refire() {
        let mut last = 0u64;
        assert!(milestone_crossed(30, 100, &mut last));
        // Smaller positions after a milestone stay silent.
        assert!(!milestone_crossed(25, 100, &mut last));
        assert!(milestone_crossed(40, 100, &mut last));
    }

    #[test]
    fn empty_totals_never_fire() {
        let mut last = 0u64;
        assert!(!milestone_crossed(0, 0, &mut last));
        assert!(!milestone_crossed(10, 0, &mut last));
    }

    #[test]
    fn guards_can_be_created_and_dropped_safely() {
        // Smoke test: the shared MultiProgress must tolerate creation and
        // scoped cleanup without panicking.
        let guard = ProgressGuard::new(10, "TEST");
        assert_eq!(guard.position(), 0);
        drop(guard);
    }
}