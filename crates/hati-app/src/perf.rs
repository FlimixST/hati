//! Periodic per-window render and event-loop profiler gated by `--perf` or `HATI_PERF=1`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use hati_gfx::{AssetMemStats, CompositorMemStats};

const REPORT_INTERVAL: Duration = Duration::from_secs(1);
const MEM_REPORT_EVERY_N_FLUSHES: u32 = 3;
const TOP_GPU_ALLOC_LABELS: usize = 8;

#[derive(Debug, Default, Clone, Copy)]
pub struct FrameReason {
    pub dirty: bool,
    pub animating: bool,
    pub scene: bool,
    pub retry: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FrameTimings {
    pub luau_us: u64,
    pub layout_us: u64,
    pub canvas_us: u64,
    pub paint_us: u64,
    pub gpu_us: u64,
    pub nodes: usize,
}

#[derive(Debug, Default)]
struct WindowAccum {
    frames: u32,
    dirty: u32,
    animating: u32,
    scene: u32,
    retry: u32,
    luau_us: u64,
    layout_us: u64,
    canvas_us: u64,
    paint_us: u64,
    gpu_us: u64,
    last_nodes: usize,
}

/// Collects event-loop wakeup counts and per-window render timings over 1-second windows.
pub struct PerfTracker {
    enabled: bool,
    window_start: Instant,
    polls: u32,
    zero_timeout: u32,
    wl_work: u32,
    wl_fd: u32,
    timers: u32,
    wakes: u32,
    other_fd: u32,
    capture_revs: u32,
    img_uploads: u32,
    flush_count: u32,
    windows: BTreeMap<String, WindowAccum>,
}

impl PerfTracker {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            window_start: Instant::now(),
            polls: 0,
            zero_timeout: 0,
            wl_work: 0,
            wl_fd: 0,
            timers: 0,
            wakes: 0,
            other_fd: 0,
            capture_revs: 0,
            img_uploads: 0,
            flush_count: 0,
            windows: BTreeMap::new(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn record_poll(&mut self, timeout: Option<Duration>, wl_has_work: bool) {
        if !self.enabled {
            return;
        }
        self.polls = self.polls.saturating_add(1);
        if timeout == Some(Duration::ZERO) {
            self.zero_timeout = self.zero_timeout.saturating_add(1);
        }
        if wl_has_work {
            self.wl_work = self.wl_work.saturating_add(1);
        }
    }

    pub fn record_wl_fd(&mut self) {
        if self.enabled {
            self.wl_fd = self.wl_fd.saturating_add(1);
        }
    }

    pub fn record_timer(&mut self) {
        if self.enabled {
            self.timers = self.timers.saturating_add(1);
        }
    }

    pub fn record_wake(&mut self) {
        if self.enabled {
            self.wakes = self.wakes.saturating_add(1);
        }
    }

    pub fn record_other_fd(&mut self) {
        if self.enabled {
            self.other_fd = self.other_fd.saturating_add(1);
        }
    }

    pub fn record_capture_rev(&mut self) {
        if self.enabled {
            self.capture_revs = self.capture_revs.saturating_add(1);
        }
    }

    pub fn record_image_upload(&mut self) {
        if self.enabled {
            self.img_uploads = self.img_uploads.saturating_add(1);
        }
    }

    pub fn record_frame(&mut self, label: &str, reason: FrameReason, timings: FrameTimings) {
        if !self.enabled {
            return;
        }
        let entry = self.windows.entry(label.to_string()).or_default();
        entry.frames = entry.frames.saturating_add(1);
        if reason.dirty {
            entry.dirty = entry.dirty.saturating_add(1);
        }
        if reason.animating {
            entry.animating = entry.animating.saturating_add(1);
        }
        if reason.scene {
            entry.scene = entry.scene.saturating_add(1);
        }
        if reason.retry {
            entry.retry = entry.retry.saturating_add(1);
        }
        entry.luau_us = entry.luau_us.saturating_add(timings.luau_us);
        entry.layout_us = entry.layout_us.saturating_add(timings.layout_us);
        entry.canvas_us = entry.canvas_us.saturating_add(timings.canvas_us);
        entry.paint_us = entry.paint_us.saturating_add(timings.paint_us);
        entry.gpu_us = entry.gpu_us.saturating_add(timings.gpu_us);
        entry.last_nodes = timings.nodes;
    }

    pub fn maybe_flush(
        &mut self,
        now: Instant,
        mem_provider: impl FnOnce() -> (CompositorMemStats, AssetMemStats),
    ) {
        if !self.enabled {
            return;
        }
        let elapsed = now.duration_since(self.window_start);
        if elapsed < REPORT_INTERVAL {
            return;
        }
        let secs = elapsed.as_secs_f64();
        let total_frames: u32 = self.windows.values().map(|w| w.frames).sum();
        let total_us: u64 = self
            .windows
            .values()
            .map(|w| w.luau_us + w.layout_us + w.canvas_us + w.paint_us + w.gpu_us)
            .sum();

        log::info!(
            target: "hati::perf",
            "[perf {secs:.2}s] frames={total_frames} render={:.1}ms | polls={} zero_to={} wl_work={} (wl={} timer={} wake={} fd={}) cap={} img={}",
            total_us as f64 / 1000.0,
            self.polls,
            self.zero_timeout,
            self.wl_work,
            self.wl_fd,
            self.timers,
            self.wakes,
            self.other_fd,
            self.capture_revs,
            self.img_uploads,
        );

        for (label, w) in &self.windows {
            let sum_us = w.luau_us + w.layout_us + w.canvas_us + w.paint_us + w.gpu_us;
            log::info!(
                target: "hati::perf",
                "  {label:<24} {:>3}f (dirty={} anim={} scene={} retry={}) nodes={:<4} | luau={:.1}ms layout={:.1}ms canvas={:.1}ms paint={:.1}ms gpu={:.1}ms (sum={:.1}ms)",
                w.frames,
                w.dirty,
                w.animating,
                w.scene,
                w.retry,
                w.last_nodes,
                w.luau_us as f64 / 1000.0,
                w.layout_us as f64 / 1000.0,
                w.canvas_us as f64 / 1000.0,
                w.paint_us as f64 / 1000.0,
                w.gpu_us as f64 / 1000.0,
                sum_us as f64 / 1000.0,
            );
        }

        self.flush_count = self.flush_count.wrapping_add(1);
        if self.flush_count == 1 || self.flush_count.is_multiple_of(MEM_REPORT_EVERY_N_FLUSHES) {
            let (comp_mem, asset_mem) = mem_provider();
            log_memory_report(&comp_mem, &asset_mem);
        }

        self.window_start = now;
        self.polls = 0;
        self.zero_timeout = 0;
        self.wl_work = 0;
        self.wl_fd = 0;
        self.timers = 0;
        self.wakes = 0;
        self.other_fd = 0;
        self.capture_revs = 0;
        self.img_uploads = 0;
        self.windows.clear();
    }
}

pub fn elapsed_us(start: Option<Instant>) -> u64 {
    start.map_or(0, |t| {
        t.elapsed().as_micros().min(u128::from(u64::MAX)) as u64
    })
}

fn log_memory_report(comp: &CompositorMemStats, assets: &AssetMemStats) {
    const MIB: f64 = 1024.0 * 1024.0;
    let rss_mib = read_proc_rss_bytes().map_or(0.0, |b| b as f64 / MIB);
    let (gpu_alloc_mib, gpu_res_mib, block_count) =
        comp.allocator.as_ref().map_or((0.0, 0.0, 0usize), |rep| {
            (
                rep.total_allocated_bytes as f64 / MIB,
                rep.total_reserved_bytes as f64 / MIB,
                rep.blocks.len(),
            )
        });

    log::info!(
        target: "hati::perf",
        "[perf mem] rss={rss_mib:.1}MiB | gpu_alloc={gpu_alloc_mib:.1}MiB gpu_res={gpu_res_mib:.1}MiB blocks={block_count} | surfaces={} (~{:.1}MiB) ext={} ({:.1}MiB) | imgs={} ({:.1}MiB) pixmaps={} ({:.1}MiB) svgs={}",
        comp.surface_count,
        comp.surface_est_bytes as f64 / MIB,
        comp.cached_external_count,
        comp.cached_external_bytes as f64 / MIB,
        assets.image_data_count,
        assets.image_data_bytes as f64 / MIB,
        assets.pixmap_count,
        assets.pixmap_bytes as f64 / MIB,
        assets.svg_count,
    );

    let Some(report) = comp.allocator.as_ref() else {
        return;
    };
    let mut by_label: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for alloc in &report.allocations {
        let key = if alloc.name.is_empty() {
            "<unnamed>"
        } else {
            alloc.name.as_str()
        };
        let entry = by_label.entry(key).or_insert((0, 0));
        entry.0 += 1;
        entry.1 = entry.1.saturating_add(alloc.size);
    }
    let mut sorted: Vec<(&str, usize, u64)> = by_label
        .into_iter()
        .map(|(k, (n, bytes))| (k, n, bytes))
        .collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.2));
    for (label, count, bytes) in sorted.into_iter().take(TOP_GPU_ALLOC_LABELS) {
        if bytes < 64 * 1024 {
            break;
        }
        log::info!(
            target: "hati::perf",
            "  gpu: {label:<36} x{count:<3} {:.2}MiB",
            bytes as f64 / MIB,
        );
    }
}

fn read_proc_rss_bytes() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}
