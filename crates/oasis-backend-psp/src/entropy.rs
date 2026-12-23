//! Best-effort random bytes.
//!
//! The PSP has no entropy source for applications. This is good enough for
//! challenge nonces and script-visible random numbers, not for keys.

use core::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// 32 hard-to-predict bytes, different on every call: SHA-256 over the RTC
/// wall clock, the microsecond system timer, a per-boot counter and an
/// MT19937 draw.
pub fn block() -> [u8; 32] {
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tick: u64 = 0;
    // SAFETY: `tick` is a valid out-pointer for the duration of the call.
    unsafe { psp::sys::sceRtcGetCurrentTick(&mut tick) };
    // SAFETY: argument-less timer read.
    let now = unsafe { psp::sys::sceKernelGetSystemTimeWide() };
    let mt = {
        let mut ctx = core::mem::MaybeUninit::uninit();
        // SAFETY: the context is initialised by Mt19937Init before the
        // read, and both calls get a pointer to the same live context.
        unsafe {
            psp::sys::sceKernelUtilsMt19937Init(ctx.as_mut_ptr(), (now as u32) ^ count);
            psp::sys::sceKernelUtilsMt19937UInt(ctx.as_mut_ptr())
        }
    };
    let mut seed = [0u8; 24];
    seed[..8].copy_from_slice(&tick.to_le_bytes());
    seed[8..16].copy_from_slice(&now.to_le_bytes());
    seed[16..20].copy_from_slice(&count.to_le_bytes());
    seed[20..].copy_from_slice(&mt.to_le_bytes());
    oasis_types::crypto::sha256(&seed)
}
