//! Stream demux helpers for video downloads: sample table traversal and
//! interleaved sample extraction.

use super::{AudioCmd, DOWNLOAD_CANCEL};
use crate::video::{StreamFrame, try_push_stream_frame};
use core::sync::atomic::Ordering;

// ---------------------------------------------------------------------------
// Stream demux helpers
// ---------------------------------------------------------------------------

/// Largest sample the stream demuxer buffers. Keyframes of the 480p streams
/// the ME can decode stay far below this; sizes come from the network, and
/// running out of memory is fatal on PSP.
pub(super) const MAX_SAMPLE_BYTES: u32 = 1024 * 1024;

/// Determine the next sample to extract (lowest file offset among pending
/// video and audio samples).
pub(super) fn next_sample_target(
    v_idx: usize,
    a_idx: usize,
    video_track: &Option<oasis_video::demux_lite::TrackInfo>,
    audio_track: &Option<oasis_video::demux_lite::TrackInfo>,
) -> Option<(u64, u32, bool)> {
    let v_next = video_track
        .as_ref()
        .and_then(|t| t.sample_offset_size(v_idx));
    let a_next = audio_track
        .as_ref()
        .and_then(|t| t.sample_offset_size(a_idx));

    match (v_next, a_next) {
        (Some((vo, vs)), Some((ao, a_s))) => {
            if vo <= ao {
                Some((vo, vs, true))
            } else {
                Some((ao, a_s, false))
            }
        },
        (Some((vo, vs)), None) => Some((vo, vs, true)),
        (None, Some((ao, a_s))) => Some((ao, a_s, false)),
        (None, None) => None,
    }
}

/// Process a chunk of HTTP data, extracting complete audio AND video
/// samples and pushing them to the respective decode threads.
///
/// Video samples are converted from AVCC to Annex B format and pushed
/// to the video thread via `VIDEO_STREAM_QUEUE`. Audio samples are
/// pushed to the audio thread via `AUDIO_QUEUE`. Both use backpressure
/// to throttle the I/O thread when consumers can't keep up.
#[allow(clippy::too_many_arguments)]
pub(super) fn process_stream_chunk(
    chunk: &[u8],
    http_pos: &mut u64,
    have_target: &mut bool,
    sample_offset: &mut u64,
    sample_size: &mut u32,
    sample_is_video: &mut bool,
    sample_data: &mut Vec<u8>,
    video_sample_data: &mut Vec<u8>,
    v_idx: &mut usize,
    a_idx: &mut usize,
    video_track: &Option<oasis_video::demux_lite::TrackInfo>,
    audio_track: &Option<oasis_video::demux_lite::TrackInfo>,
) {
    let mut chunk_pos = 0usize;

    while chunk_pos < chunk.len() {
        // Find next sample target if we don't have one.
        if !*have_target {
            match next_sample_target(*v_idx, *a_idx, video_track, audio_track) {
                Some((off, sz, is_v)) => {
                    // The stream only moves forward: a sample that starts
                    // behind it cannot be read any more. Drop it (and any
                    // absurdly large one) rather than decode other bytes.
                    if off < *http_pos || sz > MAX_SAMPLE_BYTES {
                        *(if is_v { &mut *v_idx } else { &mut *a_idx }) += 1;
                        continue;
                    }
                    *sample_offset = off;
                    *sample_size = sz;
                    *sample_is_video = is_v;
                    *have_target = true;
                    if is_v {
                        video_sample_data.clear();
                    } else {
                        sample_data.clear();
                    }
                },
                None => {
                    // All samples extracted; skip remaining data.
                    *http_pos += (chunk.len() - chunk_pos) as u64;
                    return;
                },
            }
        }

        // Skip bytes before sample start.
        if *http_pos < *sample_offset {
            let skip = (*sample_offset - *http_pos).min((chunk.len() - chunk_pos) as u64) as usize;
            chunk_pos += skip;
            *http_pos += skip as u64;
            if *http_pos < *sample_offset {
                return; // need more data to reach sample
            }
        }

        if *sample_is_video {
            // Buffer video sample data for ME H.264 decode.
            let remaining = *sample_size as usize - video_sample_data.len();
            let available = chunk.len() - chunk_pos;
            let take = core::cmp::min(remaining, available);
            video_sample_data.extend_from_slice(&chunk[chunk_pos..chunk_pos + take]);
            chunk_pos += take;
            *http_pos += take as u64;

            if video_sample_data.len() == *sample_size as usize {
                // Bail early if cancelled (don't push stale frames).
                if DOWNLOAD_CANCEL.load(Ordering::Acquire) {
                    return;
                }
                // Convert AVCC→Annex B and push to video thread.
                push_video_sample(video_sample_data, *v_idx, video_track);
                video_sample_data.clear();
                *v_idx += 1;
                *have_target = false;
            }
        } else {
            // Buffer audio sample data.
            let remaining = *sample_size as usize - sample_data.len();
            let available = chunk.len() - chunk_pos;
            let take = core::cmp::min(remaining, available);
            sample_data.extend_from_slice(&chunk[chunk_pos..chunk_pos + take]);
            chunk_pos += take;
            *http_pos += take as u64;

            if sample_data.len() == *sample_size as usize {
                // Bail early if cancelled.
                if DOWNLOAD_CANCEL.load(Ordering::Acquire) {
                    return;
                }
                let data = core::mem::take(sample_data);
                // Blocking push with backpressure: retry until the audio
                // queue has space, sleeping 8ms between attempts. This
                // throttles the I/O thread to match the audio decode rate
                // (~23ms per AAC frame at 44.1kHz/1024 samples). A 2ms
                // sleep caused ~11 futile wakeups per frame; 8ms reduces
                // this to ~3, freeing CPU for the audio decode thread.
                let mut cmd = AudioCmd::VideoAudioAac { data };
                loop {
                    match super::push_audio_cmd(cmd) {
                        Ok(()) => break,
                        Err(returned) => {
                            cmd = returned;
                            // Check if playback was stopped to avoid
                            // deadlocking the I/O thread.
                            if !crate::video::is_video_playing() {
                                break;
                            }
                            // SAFETY: sceKernelDelayThread sleeps thread.
                            unsafe {
                                psp::sys::sceKernelDelayThread(8_000);
                            }
                        },
                    }
                }
                *a_idx += 1;
                *have_target = false;
                sample_data.clear();
            }
        }
    }
}

/// Push a raw AVCC video sample to the video decode thread via
/// `VIDEO_STREAM_QUEUE` with backpressure. No Annex B conversion —
/// the NAL decoder feeds AVCC data directly to the ME.
fn push_video_sample(
    raw_data: &[u8],
    v_idx: usize,
    video_track: &Option<oasis_video::demux_lite::TrackInfo>,
) {
    let Some(vt) = video_track.as_ref() else {
        return;
    };

    let is_keyframe = vt.sample_is_keyframe(v_idx);
    let timestamp_secs = vt.sample_timestamp(v_idx);

    if v_idx < 5 || is_keyframe {
        super::io_log_verbose(&format!(
            "[IO-PUSH] v={v_idx} kf={is_keyframe} sz={} playing={}",
            raw_data.len(),
            crate::video::is_video_playing(),
        ));
    }

    let prefix_size = vt
        .avcc
        .as_ref()
        .map_or(4, |avcc| avcc.nal_length_size as u8);

    // Only include SPS/PPS on keyframes — the decoder stores them from
    // the first keyframe and reuses them for all subsequent frames.
    let (avcc_sps, avcc_pps) = if is_keyframe {
        match vt.avcc.as_ref() {
            Some(avcc) => (Some(avcc.sps.clone()), Some(avcc.pps.clone())),
            None => (None, None),
        }
    } else {
        (None, None)
    };

    // Blocking push with backpressure (same pattern as audio queue).
    let mut frame = StreamFrame {
        data: raw_data.to_vec(),
        nal_prefix_size: prefix_size,
        avcc_sps,
        avcc_pps,
        timestamp_secs,
        is_keyframe,
    };
    loop {
        match try_push_stream_frame(frame) {
            Ok(()) => break,
            Err(returned) => {
                frame = returned;
                if !crate::video::is_video_playing() {
                    break;
                }
                // SAFETY: sceKernelDelayThread sleeps the current thread.
                // Sleep 8ms — video frames arrive less frequently than
                // audio (~30fps vs ~43fps), so backpressure is rare.
                unsafe {
                    psp::sys::sceKernelDelayThread(8_000);
                }
            },
        }
    }
}
