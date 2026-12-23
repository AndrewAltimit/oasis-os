//! Per-frame cost counters for the autorun `stats` command: display-list
//! bytes, and the time the main loop needs to build a frame.

use core::sync::atomic::{AtomicU32, Ordering};

static FRAMES: AtomicU32 = AtomicU32::new(0);
static LIST_PEAK: AtomicU32 = AtomicU32::new(0);
static BUSY_SUM_US: AtomicU32 = AtomicU32::new(0);
static BUSY_MAX_US: AtomicU32 = AtomicU32::new(0);
static STARTED_AT_US: AtomicU32 = AtomicU32::new(0);

/// Costs of the frames since the last [`take`].
pub struct FrameStats {
    pub frames: u32,
    /// Most display-list bytes one frame used.
    pub list_peak: u32,
    /// Time from the previous buffer swap to the end of the frame's list.
    pub busy_avg_us: u32,
    pub busy_max_us: u32,
}

fn now_us() -> u32 {
    // SAFETY: argument-less clock read.
    unsafe { psp::sys::sceKernelGetSystemTimeLow() }
}

pub(crate) fn frame_started() {
    STARTED_AT_US.store(now_us(), Ordering::Relaxed);
}

pub(crate) fn frame_built(list_bytes: usize) {
    let busy = now_us().wrapping_sub(STARTED_AT_US.load(Ordering::Relaxed));
    FRAMES.fetch_add(1, Ordering::Relaxed);
    LIST_PEAK.fetch_max(list_bytes as u32, Ordering::Relaxed);
    BUSY_SUM_US.fetch_add(busy, Ordering::Relaxed);
    BUSY_MAX_US.fetch_max(busy, Ordering::Relaxed);
}

/// Read and reset the counters.
pub fn take() -> FrameStats {
    let frames = FRAMES.swap(0, Ordering::Relaxed);
    FrameStats {
        frames,
        list_peak: LIST_PEAK.swap(0, Ordering::Relaxed),
        busy_avg_us: BUSY_SUM_US.swap(0, Ordering::Relaxed) / frames.max(1),
        busy_max_us: BUSY_MAX_US.swap(0, Ordering::Relaxed),
    }
}
