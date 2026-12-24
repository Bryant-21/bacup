//! Trains the aligner's acoustic model from `build_dataset` output on the GPU (wgpu) and writes `data/aligner.bin`.
//!
//! Whole lines go through the `model` convolution stack: an input layer over `MK_LIPGEN_INPUT_OFFSETS` frames of 40
//! log-mel bands, residual ReLU blocks with offsets `[-d, 0, d]` for each of `MK_LIPGEN_DILATIONS`, all
//! `MK_LIPGEN_CHANNELS` wide, and a 1x1 output to 43 phonemes; softmax cross-entropy against the frame labels, Adam
//! with warm-up and cosine decay. Batches pack whole lines into `ROWS` frames, so every frame sees its inference
//! context. Everything but batch packing runs in `train_aligner.wgsl`.
//! 2% of the lines are kept back for frame accuracy; `MK_LIPGEN_HELD` (a `build_dataset` file of held-out voice
//! types) is scored too and picks the checkpoint written, else the 2% does.
//! Env: `MK_LIPGEN_DATASET`, `MK_LIPGEN_EPOCHS` (default 10), `MK_LIPGEN_LR` (peak, default 1e-3),
//! `MK_LIPGEN_MODEL_OUT` (default crates/lipgen/data/aligner.bin), `MK_LIPGEN_CHECKPOINTS` (a directory for every
//! epoch's weights), `MK_LIPGEN_SEED`, `MK_LIPGEN_ONSET=0` (no onset head: by default the output also predicts which
//! phoneme starts at each frame, `model::ONSET_OUTPUTS`).

use lipgen::model::{Layer, Model, ONSET_OUTPUTS, RELU, RESIDUAL};
use lipgen::phoneme::COUNT;
use wgpu::util::DeviceExt;

const ROWS: usize = 16_384;
const VALIDATION_EVERY: usize = 50;
const WEIGHT_SPLITS: usize = 32;
const WARMUP: f32 = 500.0;

#[derive(Default)]
struct Dataset {
    bands: usize,
    /// f16 pairs, as `train_aligner.wgsl` reads them.
    mel: Vec<u32>,
    labels: Vec<u32>,
    /// Per line, [first, end) frame.
    ranges: Vec<(u32, u32)>,
}

fn load(path: &str, data: &mut Dataset) -> std::ops::Range<usize> {
    use std::io::Read;
    let mut file = std::io::BufReader::with_capacity(1 << 22, std::fs::File::open(path).unwrap());
    let mut word = || {
        let mut b = [0u8; 4];
        file.read_exact(&mut b).unwrap();
        u32::from_le_bytes(b) as usize
    };
    let (lines, bands) = (word(), word());
    drop(word);
    assert!(data.bands == 0 || data.bands == bands);
    data.bands = bands;
    let start = data.ranges.len();
    let mut buf = Vec::new();
    for _ in 0..lines {
        let mut b = [0u8; 4];
        file.read_exact(&mut b).unwrap();
        let frames = u32::from_le_bytes(b) as usize;
        buf.resize(frames * (bands * 4 + 1), 0);
        file.read_exact(&mut buf).unwrap();
        let (mel, labels) = buf.split_at(frames * bands * 4);
        let value = |c: &[u8]| u32::from(lipgen::model::f32_to_f16(f32::from_le_bytes(c.try_into().unwrap())));
        data.mel.extend(mel.chunks_exact(8).map(|p| value(&p[..4]) | value(&p[4..]) << 16));
        let first = data.labels.len() as u32;
        data.labels.extend(labels.iter().map(|&l| u32::from(l)));
        data.ranges.push((first, data.labels.len() as u32));
    }
    start..data.ranges.len()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn uniform(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn normal(&mut self) -> f32 {
        let (a, b) = (self.uniform().max(1e-7), self.uniform());
        (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
    }
}

fn layer(offsets: Vec<i32>, inputs: usize, outputs: usize, flags: u32, gain: f32, rng: &mut Rng) -> Layer {
    let fan_in = offsets.len() * inputs;
    let scale = gain * (2.0 / fan_in as f32).sqrt();
    Layer { weights: (0..fan_in * outputs).map(|_| rng.normal() * scale).collect(), offsets, inputs, outputs, flags, biases: vec![0.0; outputs] }
}

fn bytes<T: Copy>(values: &[T]) -> &[u8] {
    // SAFETY: only called with u32/i32/f32 slices, which have no padding.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), std::mem::size_of_val(values)) }
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

impl Gpu {
    fn new() -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("GPU adapter");
        let limits = adapter.limits();
        eprintln!("GPU: {}, max storage binding {} MB", adapter.get_info().name, limits.max_storage_buffer_binding_size >> 20);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("lipgen trainer"),
            required_limits: wgpu::Limits {
                max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size,
                max_buffer_size: limits.max_buffer_size,
                max_storage_buffers_per_shader_stage: 8,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        }))
        .expect("GPU device");
        Self { device, queue }
    }

    fn storage(&self, contents: &[u8]) -> wgpu::Buffer {
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        })
    }

    fn scratch(&self, floats: usize) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (floats.max(1) * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    }

    fn uniform(&self, words: &[u32]) -> wgpu::Buffer {
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytes(words),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        })
    }

    fn bind(&self, pipeline: &wgpu::ComputePipeline, buffers: &[&wgpu::Buffer]) -> wgpu::BindGroup {
        let entries: Vec<wgpu::BindGroupEntry> =
            buffers.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() }).collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipeline.get_bind_group_layout(0), entries: &entries })
    }

    fn read(&self, buffer: &wgpu::Buffer) -> Vec<f32> {
        let size = buffer.size();
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, size);
        self.queue.submit([encoder.finish()]);
        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let values = slice.get_mapped_range().unwrap().chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        staging.unmap();
        values
    }
}

/// Workgroups for `n` threads of 256, wrapped into y past the 65535 limit (as the shader expects).
fn groups(n: usize) -> (u32, u32) {
    let g = n.div_ceil(256);
    if g <= 65_535 { (g as u32, 1) } else { (65_535, g.div_ceil(65_535) as u32) }
}

/// Packs `lines` (in order) into batches of `ROWS` rows: (frame, segment lo, segment hi, valid).
fn batches(lines: &[usize], ranges: &[(u32, u32)]) -> Vec<Vec<[u32; 4]>> {
    let mut out: Vec<Vec<[u32; 4]>> = vec![Vec::with_capacity(ROWS)];
    for &line in lines {
        let (first, end) = ranges[line];
        let mut f = first;
        while f < end {
            let len = ((end - f) as usize).min(ROWS);
            if out.last().unwrap().len() + len > ROWS {
                out.push(Vec::with_capacity(ROWS));
            }
            let batch = out.last_mut().unwrap();
            let lo = batch.len() as u32;
            let hi = lo + len as u32 - 1;
            batch.extend((0..len as u32).map(|i| [f + i, lo, hi, 1]));
            f += len as u32;
        }
    }
    for batch in &mut out {
        while batch.len() < ROWS {
            let r = batch.len() as u32;
            batch.push([0, r, r, 0]);
        }
    }
    out
}

fn main() {
    let path = std::env::var("MK_LIPGEN_DATASET").expect("MK_LIPGEN_DATASET");
    let env = |k: &str| std::env::var(k).ok();
    let epochs: usize = env("MK_LIPGEN_EPOCHS").and_then(|v| v.parse().ok()).unwrap_or(10);
    let out_path = env("MK_LIPGEN_MODEL_OUT").unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/data/aligner.bin").to_string());
    let list = |v: String| -> Vec<i32> { v.split(',').filter(|s| !s.trim().is_empty()).map(|s| s.trim().parse().unwrap()).collect() };
    let channels: usize = env("MK_LIPGEN_CHANNELS").and_then(|v| v.parse().ok()).unwrap_or(192);
    let dilations = list(env("MK_LIPGEN_DILATIONS").unwrap_or_else(|| "1,2,4,8,16,1,2,4,8,16".into()));
    let input_offsets = list(env("MK_LIPGEN_INPUT_OFFSETS").unwrap_or_else(|| "-2,-1,0,1,2".into()));
    let peak_lr: f32 = env("MK_LIPGEN_LR").and_then(|v| v.parse().ok()).unwrap_or(1e-3);
    let checkpoints = env("MK_LIPGEN_CHECKPOINTS");
    let onset_head = env("MK_LIPGEN_ONSET").is_none_or(|v| v != "0");
    let started = std::time::Instant::now();
    let mut data = Dataset::default();
    let train_lines = load(&path, &mut data);
    let held_lines = env("MK_LIPGEN_HELD").map_or(0..0, |p| load(&p, &mut data));
    let bands = data.bands;
    assert_eq!(bands, 40, "train_aligner.wgsl hard-codes 40 bands");
    let mut counts = [1.0f64; COUNT];
    let mut durations: Vec<Vec<f32>> = vec![Vec::new(); COUNT];
    for &(first, end) in &data.ranges[train_lines.clone()] {
        let labels = &data.labels[first as usize..end as usize];
        labels.iter().for_each(|&l| counts[l as usize] += 1.0);
        for run in labels.chunk_by(|a, b| a == b) {
            durations[run[0] as usize].push((run.len() as f32 * 0.01).ln());
        }
    }
    // Onset labels in bits 8..15: phoneme + 1 on a line's frames where the label changes.
    for &(first, end) in &data.ranges {
        for f in first as usize + 1..end as usize {
            let (prev, cur) = (data.labels[f - 1] & 255, data.labels[f] & 255);
            if prev != cur {
                data.labels[f] |= (cur + 1) << 8;
            }
        }
    }
    let total: f64 = counts.iter().sum();
    let log_prior: [f32; COUNT] = std::array::from_fn(|c| (counts[c] / total).ln() as f32);
    let stat = |d: &[f32]| {
        if d.len() < 20 {
            return ((0.07f32).ln(), 0.5);
        }
        let mean = d.iter().sum::<f32>() / d.len() as f32;
        (mean, (d.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / d.len() as f32).sqrt().max(0.2))
    };
    let mut rng = Rng(0x5eed_1234_abcd_ef01 ^ env("MK_LIPGEN_SEED").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0));
    let mut layers = vec![layer(input_offsets, bands, channels, RELU, 1.0, &mut rng)];
    for &d in &dilations {
        layers.push(layer(vec![-d, 0, d], channels, channels, RELU | RESIDUAL, 0.5, &mut rng));
    }
    let outputs = if onset_head { ONSET_OUTPUTS } else { COUNT };
    layers.push(layer(vec![0], channels, outputs, 0, 0.7, &mut rng));
    assert!(layers.iter().all(|l| l.offsets.len() <= 16), "train_aligner.wgsl holds 16 offsets per layer");
    let mut model = Model {
        mel_bands: bands,
        layers,
        log_prior,
        duration_log_mean: std::array::from_fn(|c| stat(&durations[c]).0),
        duration_log_sd: std::array::from_fn(|c| stat(&durations[c]).1),
    };
    let params: usize = model.layers.iter().map(|l| l.weights.len() + l.biases.len()).sum();
    let (mut train, mut validation, mut held) = (Vec::new(), Vec::new(), Vec::new());
    for line in 0..data.ranges.len() {
        if held_lines.contains(&line) {
            held.push(line);
        } else if line % VALIDATION_EVERY == 0 {
            validation.push(line);
        } else {
            train.push(line);
        }
    }

    let gpu = Gpu::new();
    let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("lipgen trainer"),
        source: wgpu::ShaderSource::Wgsl(include_str!("train_aligner.wgsl").into()),
    });
    let pipeline = |entry: &str| {
        gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(entry),
            layout: None,
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        })
    };
    let [load_p, im2col_p, gemm_p, activate_p, softmax_p, col2im_p, bias_p, adam_p] =
        ["load", "im2col", "gemm", "activate", "softmax", "col2im", "bias_grad", "adam"].map(pipeline);

    const MEL_SPLIT: usize = 500_000_000; // as in train_aligner.wgsl
    assert!(data.mel.len() <= 2 * MEL_SPLIT, "dataset exceeds the two mel bindings");
    let (mel_lo, mel_hi) = data.mel.split_at(data.mel.len().min(MEL_SPLIT));
    let mel = gpu.storage(bytes(mel_lo));
    let mel_hi = gpu.storage(bytes(if mel_hi.is_empty() { &[0u32][..] } else { mel_hi }));
    let labels = gpu.storage(bytes(&data.labels));
    let check_line = validation[0];
    let (cf, ce) = data.ranges[check_line];
    let check_mel: Vec<Vec<f32>> = (cf..ce)
        .map(|f| (0..bands).map(|b| { let at = f as usize * bands + b; lipgen::model::f16_to_f32((data.mel[at / 2] >> (16 * (at % 2))) as u16) }).collect())
        .collect();
    data.mel = Vec::new();
    let rows = gpu.scratch(ROWS * 4);
    let stats = gpu.scratch(2);
    let step = gpu.uniform(&[ROWS as u32, 1f32.to_bits(), 0, 0]);
    let n = model.layers.len();
    let widths: Vec<usize> = std::iter::once(bands).chain(model.layers.iter().map(|l| l.outputs)).collect();
    let acts: Vec<wgpu::Buffer> = widths.iter().map(|&w| gpu.scratch(ROWS * w)).collect();
    let dps: Vec<wgpu::Buffer> = model.layers.iter().map(|l| gpu.scratch(ROWS * l.outputs)).collect();
    let col_width = model.layers.iter().map(|l| l.offsets.len() * l.inputs).max().unwrap();
    let col = gpu.scratch(ROWS * col_width);
    let dcol = gpu.scratch(ROWS * col_width);
    struct GpuLayer {
        w: wgpu::Buffer,
        b: wgpu::Buffer,
        binds: Vec<wgpu::BindGroup>,
    }
    let gemm = |m: usize, nn: usize, k: usize, flags: u32, kc: usize| gpu.uniform(&[m as u32, nn as u32, k as u32, flags, kc.next_multiple_of(16) as u32, 0, 0, 0]);
    let gpu_layers: Vec<GpuLayer> = model
        .layers
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let kc = l.offsets.len() * l.inputs;
            let mut shape = vec![l.inputs as u32, l.outputs as u32, l.offsets.len() as u32, l.flags];
            shape.extend((0..16).map(|k| l.offsets.get(k).copied().unwrap_or(0) as u32));
            let shape = gpu.uniform(&shape);
            let (w, b) = (gpu.storage(bytes(&l.weights)), gpu.storage(bytes(&l.biases)));
            let (gw, gb) = (gpu.scratch(WEIGHT_SPLITS * l.weights.len()), gpu.scratch(l.outputs));
            let (mw, vw, mb, vb) = (gpu.scratch(l.weights.len()), gpu.scratch(l.weights.len()), gpu.scratch(l.outputs), gpu.scratch(l.outputs));
            let (forward, dw, dcol_u) = (gemm(ROWS, l.outputs, kc, 0, kc), gemm(kc, l.outputs, ROWS, 1, ROWS / WEIGHT_SPLITS), gemm(ROWS, kc, l.outputs, 2, l.outputs));
            let (count_w, count_b) = (gpu.uniform(&[l.weights.len() as u32, WEIGHT_SPLITS as u32, 0, 0]), gpu.uniform(&[l.outputs as u32, 1, 0, 0]));
            let mut binds = vec![
                gpu.bind(&im2col_p, &[&step, &shape, &rows, &acts[i], &col]),
                gpu.bind(&gemm_p, &[&forward, &col, &w, &acts[i + 1]]),
                gpu.bind(&activate_p, &[&step, &shape, &acts[i], &b, &acts[i + 1]]),
                gpu.bind(&gemm_p, &[&dw, &col, &dps[i], &gw]),
                gpu.bind(&bias_p, &[&step, &shape, &dps[i], &gb]),
                gpu.bind(&adam_p, &[&step, &count_w, &gw, &w, &mw, &vw]),
                gpu.bind(&adam_p, &[&step, &count_b, &gb, &b, &mb, &vb]),
            ];
            if i > 0 {
                binds.push(gpu.bind(&gemm_p, &[&dcol_u, &dps[i], &w, &dcol]));
                binds.push(gpu.bind(&col2im_p, &[&step, &shape, &rows, &dcol, &dps[i], &acts[i], &dps[i - 1]]));
            }
            GpuLayer { w, b, binds }
        })
        .collect();
    let load_bind = gpu.bind(&load_p, &[&step, &mel, &mel_hi, &rows, &acts[0]]);
    let softmax_bind = gpu.bind(&softmax_p, &[&step, &acts[n], &rows, &labels, &dps[n - 1], &stats]);
    eprintln!(
        "{} lines ({} held, {} validation), {} training frames, {} layers x {channels}, dilations {dilations:?}, {params} parameters, peak lr {peak_lr}, uploaded in {:.0?}",
        data.ranges.len(),
        held.len(),
        validation.len(),
        train.iter().map(|&l| data.ranges[l].1 - data.ranges[l].0).sum::<u32>(),
        n,
        started.elapsed()
    );

    let shapes: Vec<(usize, usize, usize)> = model.layers.iter().map(|l| (l.offsets.len() * l.inputs, l.inputs, l.outputs)).collect();
    let run = |batch: &[[u32; 4]], lr: f32, training: bool| {
        let valid = batch.iter().filter(|r| r[3] != 0).count().max(1) as f32;
        gpu.queue.write_buffer(&rows, 0, bytes(batch.as_flattened()));
        gpu.queue.write_buffer(&step, 0, bytes(&[ROWS as u32, valid.to_bits(), lr.to_bits(), u32::from(training)]));
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            let mut go = |p: &wgpu::ComputePipeline, b: &wgpu::BindGroup, (x, y, z): (u32, u32, u32)| {
                pass.set_pipeline(p);
                pass.set_bind_group(0, b, &[]);
                pass.dispatch_workgroups(x, y, z);
            };
            let flat = |threads: usize| {
                let (x, y) = groups(threads);
                (x, y, 1)
            };
            let tiles = |m: usize, n: usize, z: usize| (n.div_ceil(64) as u32, m.div_ceil(64) as u32, z as u32);
            go(&load_p, &load_bind, flat(ROWS * bands));
            for (l, &(kc, _, outputs)) in gpu_layers.iter().zip(&shapes) {
                go(&im2col_p, &l.binds[0], flat(ROWS * kc));
                go(&gemm_p, &l.binds[1], tiles(ROWS, outputs, 1));
                go(&activate_p, &l.binds[2], flat(ROWS * outputs));
            }
            go(&softmax_p, &softmax_bind, (ROWS.div_ceil(64) as u32, 1, 1));
            if training {
                for (i, (l, &(kc, inputs, outputs))) in gpu_layers.iter().zip(&shapes).enumerate().rev() {
                    go(&im2col_p, &l.binds[0], flat(ROWS * kc));
                    go(&gemm_p, &l.binds[3], tiles(kc, outputs, WEIGHT_SPLITS));
                    go(&bias_p, &l.binds[4], (outputs as u32, 1, 1));
                    if i > 0 {
                        go(&gemm_p, &l.binds[7], tiles(ROWS, kc, 1));
                        go(&col2im_p, &l.binds[8], flat(ROWS * inputs));
                    }
                    go(&adam_p, &l.binds[5], flat(kc * outputs));
                    go(&adam_p, &l.binds[6], flat(outputs));
                }
            }
        }
        gpu.queue.submit([encoder.finish()]);
    };
    let read_stats = || {
        let raw = gpu.read(&stats);
        (raw[0].to_bits() as f64, raw[1].to_bits() as f64 / 10.0)
    };
    let frames_of = |lines: &[usize]| lines.iter().map(|&l| (data.ranges[l].1 - data.ranges[l].0) as f64).sum::<f64>();
    let score = |lines: &[usize]| {
        gpu.queue.write_buffer(&stats, 0, bytes(&[0u32; 2]));
        for batch in batches(lines, &data.ranges) {
            run(&batch, 0.0, false);
        }
        read_stats().0 / frames_of(lines).max(1.0)
    };
    let probe: Vec<usize> = train.iter().copied().step_by(VALIDATION_EVERY).collect();
    let (beta1, beta2) = (0.9f32, 0.999f32);
    let mut t = 0i32;
    let total_steps = (epochs * batches(&train, &data.ranges).len()) as f32;
    let (mut best, mut best_epoch) = (-1.0f64, 0);
    for epoch in 0..epochs {
        for i in (1..train.len()).rev() {
            train.swap(i, (rng.next() % (i as u64 + 1)) as usize);
        }
        gpu.queue.write_buffer(&stats, 0, bytes(&[0u32; 2]));
        for batch in batches(&train, &data.ranges) {
            t += 1;
            let warm = (t as f32 / WARMUP).min(1.0);
            let lr = warm * peak_lr * (0.02 + 0.49 * (1.0 + (std::f32::consts::PI * t as f32 / total_steps).cos()));
            let corrected = lr * (1.0 - beta2.powi(t)).sqrt() / (1.0 - beta1.powi(t));
            run(&batch, corrected, true);
            if t % 32 == 0 {
                gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
        }
        let (_, loss) = read_stats();
        let loss = loss / frames_of(&train);
        let train_acc = score(&probe);
        let val_acc = score(&validation);
        let held_acc = score(&held);
        let pick = if held.is_empty() { val_acc } else { held_acc };
        for (l, g) in model.layers.iter_mut().zip(&gpu_layers) {
            l.weights = gpu.read(&g.w);
            l.biases = gpu.read(&g.b);
        }
        if let Some(dir) = &checkpoints {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(format!("{dir}/epoch_{epoch:02}.bin"), model.to_bytes()).unwrap();
        }
        let improved = pick > best && loss.is_finite();
        if improved {
            (best, best_epoch) = (pick, epoch);
            std::fs::write(&out_path, model.to_bytes()).unwrap();
        }
        eprintln!(
            "epoch {epoch}: loss {loss:.3}, frame acc train {train_acc:.4} / validation {val_acc:.4} / held-out voices {held_acc:.4}{}, {:.0?} elapsed",
            if improved { " *" } else { "" },
            started.elapsed()
        );
    }
    run(&batches(&[check_line], &data.ranges)[0], 0.0, false);
    let logits = gpu.read(&acts[n]);
    let cpu = model.frames(&check_mel);
    let width = model.layers.last().unwrap().outputs;
    let diff = cpu.iter().zip(logits.chunks_exact(width)).map(|(c, g)| {
        let p = lipgen::model::log_softmax(&g[..COUNT]);
        let onset = (width > COUNT).then(|| (0..COUNT).map(|k| (c.onset[k] - (g[COUNT + 1 + k] - g[COUNT])).abs()).fold(0.0f32, f32::max));
        c.log_posterior.iter().zip(&p).map(|(a, b)| (a - b).abs()).fold(onset.unwrap_or(0.0), f32::max)
    });
    eprintln!("GPU vs CPU forward on one line: max |log posterior diff| {:.5}", diff.fold(0.0f32, f32::max));
    println!("wrote {out_path} ({} bytes, epoch {best_epoch}, selection acc {best:.4}) in {:.0?}", model.to_bytes().len(), started.elapsed());
}
