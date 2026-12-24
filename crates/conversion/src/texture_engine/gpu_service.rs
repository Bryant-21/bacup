//! The texture engine's BC7 client of the run's GPU service thread (`regen_core::gpu`), which coalesces queued chains into
//! larger dispatch batches. Rayon workers submit whole mip chains and block on a reply (a full queue waits: GPU and CPU BC7 bytes
//! differ). Small textures (< min_pixels) encode on the calling worker; `start_cpu_only()` (--cpu-textures) queues nothing.

use conv_core::error::ConversionError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crossbeam_channel::{Receiver, Sender, bounded};
use regen_core::gpu::{GpuQueue, GpuThread};

const MAX_COALESCED_PIXELS: u64 = 32 * 1024 * 1024;

struct GpuRequest {
    queued_at: std::time::Instant,
    images: Arc<directxtex_native::Rgba8MipChain>,
    srgb: bool,
    reply: Sender<GpuReply>,
}

enum GpuReply {
    Payloads(Vec<Vec<u8>>),
    /// GPU failed or unavailable: images returned so the caller CPU-encodes.
    Bounce(Arc<directxtex_native::Rgba8MipChain>),
}

#[derive(Debug, Default, Clone, Copy)]
pub struct GpuServiceStats {
    pub queue_ns: u64,
    pub dispatch_ns: u64,
    pub blocking_call_ns: u64,
    pub gpu_submissions: u64,
    pub gpu_dispatch_batches: u64,
    pub cpu_encodes: u64,
    pub overflow_to_cpu: u64,
    pub gpu_failures: u64,
}

#[derive(Default)]
struct Counters {
    queue_ns: AtomicU64,
    dispatch_ns: AtomicU64,
    blocking_call_ns: AtomicU64,
    gpu_submissions: AtomicU64,
    gpu_dispatch_batches: AtomicU64,
    cpu_encodes: AtomicU64,
    overflow_to_cpu: AtomicU64,
    gpu_failures: AtomicU64,
}

pub struct GpuService {
    queue: Option<GpuQueue<GpuRequest>>,
    counters: Arc<Counters>,
}

fn cpu_encode_chain(images: &[(u32, u32, Vec<u8>)], srgb: bool) -> Result<Vec<Vec<u8>>, ConversionError> {
    // Per level, not as one-level chains: the chain encoder stretches a top level up to whole blocks, which flattens a 2- or 3-texel mip.
    images
        .iter()
        .map(|(w, h, px)| directxtex_native::bc7_level_payload(*w, *h, px, srgb).map_err(ConversionError::external))
        .collect()
}

impl GpuService {
    pub fn start(queue_cap: usize) -> Self {
        let counters = Arc::new(Counters::default());
        let drain_counters = Arc::clone(&counters);
        let gpu_dead = AtomicBool::new(false);
        let queue = GpuQueue::new(GpuThread::shared(), queue_cap, move |rx: &Receiver<GpuRequest>| {
            drain(rx, &gpu_dead, &drain_counters)
        });
        Self {
            queue: Some(queue),
            counters,
        }
    }

    pub fn start_cpu_only() -> Self {
        Self {
            queue: None,
            counters: Arc::new(Counters::default()),
        }
    }

    /// Encodes one texture's mip chain to BC7 payloads (no DDS headers). Never fails on GPU trouble: the CPU fallback is always taken.
    pub fn encode_bc7(
        &self,
        images: Vec<(u32, u32, Vec<u8>)>,
        srgb: bool,
        min_pixels: u32,
    ) -> Result<Vec<Vec<u8>>, ConversionError> {
        self.encode_bc7_shared(Arc::new(images), srgb, min_pixels)
    }

    pub fn encode_bc7_shared(
        &self,
        images: Arc<directxtex_native::Rgba8MipChain>,
        srgb: bool,
        min_pixels: u32,
    ) -> Result<Vec<Vec<u8>>, ConversionError> {
        let _timer =
            directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Encode);
        if images.is_empty() {
            return Ok(Vec::new());
        }
        let base_pixels = u64::from(images[0].0) * u64::from(images[0].1);
        let Some(queue) = self.queue.as_ref().filter(|_| base_pixels >= u64::from(min_pixels)) else {
            self.counters.cpu_encodes.fetch_add(1, Ordering::Relaxed);
            return cpu_encode_chain(&images, srgb);
        };
        let (reply_tx, reply_rx) = bounded(1);
        let request = GpuRequest {
            queued_at: std::time::Instant::now(),
            images,
            srgb,
            reply: reply_tx,
        };
        // Blocking, never the CPU on a full queue: GPU and CPU BC7 bytes differ, so output must not depend on load.
        match queue.push(request) {
            Ok(()) => {
                let wait = directxtex_native::profiling::Timer::new(
                    directxtex_native::profiling::Stage::GpuWait,
                );
                let reply = reply_rx.recv();
                drop(wait);
                match reply {
                    Ok(GpuReply::Payloads(payloads)) => {
                        self.counters
                            .gpu_submissions
                            .fetch_add(1, Ordering::Relaxed);
                        Ok(payloads)
                    }
                    Ok(GpuReply::Bounce(images)) => {
                        self.counters.gpu_failures.fetch_add(1, Ordering::Relaxed);
                        self.counters.cpu_encodes.fetch_add(1, Ordering::Relaxed);
                        cpu_encode_chain(&images, srgb)
                    }
                    Err(_) => Err(ConversionError::InvalidData("gpu service thread terminated".to_string())),
                }
            }
            Err(_) => Err(ConversionError::InvalidData("gpu queue closed".to_string())),
        }
    }

    pub fn stats(&self) -> GpuServiceStats {
        GpuServiceStats {
            queue_ns: self.counters.queue_ns.load(Ordering::Relaxed),
            dispatch_ns: self.counters.dispatch_ns.load(Ordering::Relaxed),
            blocking_call_ns: self.counters.blocking_call_ns.load(Ordering::Relaxed),
            gpu_submissions: self.counters.gpu_submissions.load(Ordering::Relaxed),
            gpu_dispatch_batches: self.counters.gpu_dispatch_batches.load(Ordering::Relaxed),
            cpu_encodes: self.counters.cpu_encodes.load(Ordering::Relaxed),
            overflow_to_cpu: self.counters.overflow_to_cpu.load(Ordering::Relaxed),
            gpu_failures: self.counters.gpu_failures.load(Ordering::Relaxed),
        }
    }

    /// Every request has its reply by now (encodes block on them), so this only releases the queue.
    pub fn shutdown(self) {}
}

/// Runs on the GPU thread: takes every queued request, coalescing same-format chains into batches.
fn drain(rx: &Receiver<GpuRequest>, gpu_dead: &AtomicBool, counters: &Counters) {
    while let Ok(first) = rx.try_recv() {
        let mut batch = vec![first];
        let mut pixels: u64 = chain_pixels(&batch[0].images);
        loop {
            if pixels >= MAX_COALESCED_PIXELS {
                break;
            }
            match rx.try_recv() {
                Ok(req) if req.srgb == batch[0].srgb => {
                    pixels += chain_pixels(&req.images);
                    batch.push(req);
                }
                Ok(req) => {
                    process_batch(
                        std::mem::replace(&mut batch, vec![req]),
                        gpu_dead,
                        counters,
                    );
                    pixels = chain_pixels(&batch[0].images);
                }
                Err(_) => break,
            }
        }
        process_batch(batch, gpu_dead, counters);
    }
}

fn chain_pixels(images: &[(u32, u32, Vec<u8>)]) -> u64 {
    images
        .iter()
        .map(|(w, h, _)| u64::from(*w) * u64::from(*h))
        .sum()
}

fn process_batch(batch: Vec<GpuRequest>, gpu_dead: &AtomicBool, counters: &Counters) {
    if batch.is_empty() {
        return;
    }
    let dequeued = std::time::Instant::now();
    for request in &batch {
        counters.queue_ns.fetch_add(
            dequeued.duration_since(request.queued_at).as_nanos() as u64,
            Ordering::Relaxed,
        );
    }
    if gpu_dead.load(Ordering::Relaxed) {
        for req in batch {
            let _ = req.reply.send(GpuReply::Bounce(req.images));
        }
        return;
    }
    let srgb = batch[0].srgb;
    let refs: Vec<(u32, u32, &[u8])> = batch
        .iter()
        .flat_map(|r| r.images.iter().map(|(w, h, p)| (*w, *h, p.as_slice())))
        .collect();
    let pixels: u64 = refs
        .iter()
        .map(|(w, h, _)| u64::from(*w) * u64::from(*h))
        .sum();
    let started = std::time::Instant::now();
    let (result, timings) = directxtex_native::profiling::capture(|| {
        directxtex_native::compress_bc7_gpu_batch(&refs, srgb)
    });
    counters
        .dispatch_ns
        .fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    counters
        .blocking_call_ns
        .fetch_add(timings.gpu_wait_ns, Ordering::Relaxed);
    match result {
        Ok(mut payloads) => {
            counters
                .gpu_dispatch_batches
                .fetch_add(1, Ordering::Relaxed);
            let elapsed_ms = started.elapsed().as_millis();
            if elapsed_ms > 1000 {
                eprintln!(
                    "[gpu_timing] slow dispatch chains={} pixels={pixels} elapsed_ms={elapsed_ms}",
                    batch.len()
                );
            }
            for req in batch {
                let rest = payloads.split_off(req.images.len());
                let mine = std::mem::replace(&mut payloads, rest);
                let _ = req.reply.send(GpuReply::Payloads(mine));
            }
        }
        Err(err) => {
            // Device unavailable or dispatch failed: mark dead (later requests bounce fast) and bounce this batch to the callers' CPU.
            // Must be loud: every large texture silently CPU-encodes afterwards.
            gpu_dead.store(true, Ordering::Relaxed);
            eprintln!(
                "[gpu_timing] GPU DEAD after {}ms — all remaining large textures fall back to CPU BC7: {err}",
                started.elapsed().as_millis()
            );
            for req in batch {
                let _ = req.reply.send(GpuReply::Bounce(req.images));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(seed: u8) -> Vec<(u32, u32, Vec<u8>)> {
        [(8u32, 8u32), (4, 4), (2, 2), (1, 1)]
            .iter()
            .map(|(w, h)| {
                let px = (0..(*w as usize) * (*h as usize))
                    .flat_map(|i| [(i as u8).wrapping_add(seed), 7, 99, 255])
                    .collect();
                (*w, *h, px)
            })
            .collect()
    }

    #[test]
    fn service_output_matches_direct_batch_when_gpu_present() {
        let imgs = chain(3);
        let refs: Vec<(u32, u32, &[u8])> = imgs
            .iter()
            .map(|(w, h, p)| (*w, *h, p.as_slice()))
            .collect();
        let direct = match directxtex_native::compress_bc7_gpu_batch(&refs, false) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("skip: no usable GPU ({e})");
                return;
            }
        };
        let svc = GpuService::start(4);
        let (via_service, timings) =
            directxtex_native::profiling::capture(|| svc.encode_bc7(imgs, false, 0).unwrap());
        assert!(timings.gpu_wait_ns > 0);
        assert!(svc.stats().queue_ns > 0);
        assert!(svc.stats().dispatch_ns >= svc.stats().blocking_call_ns);
        assert_eq!(via_service, direct);
        assert_eq!(svc.stats().gpu_submissions, 1);
        svc.shutdown();
    }
}
