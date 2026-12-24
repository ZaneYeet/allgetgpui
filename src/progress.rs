//! Lightweight monotonic progress, throughput, and ETA estimator.
//!
//! Uses an exponentially weighted moving average (EWMA) over byte counts when
//! emitted (e.g. `42.5 MB / 100 MB`) or percentage rate otherwise, keeping zero
//! unbounded history buffers.

use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// Snapshot sent from a worker thread (or elevated helper) to the UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    pub percent: Option<f32>,
    pub speed_bps: Option<f64>,
    pub eta_secs: Option<u64>,
    pub elapsed_secs: u64,
    pub stage: String,
}

impl ProgressSnapshot {
    #[must_use]
    pub fn initial(stage: impl Into<String>) -> Self {
        Self {
            percent: Some(3.0),
            speed_bps: None,
            eta_secs: None,
            elapsed_secs: 0,
            stage: stage.into(),
        }
    }

    /// Format a compact label suitable for table rows and the status bar.
    #[must_use]
    pub fn display_label(&self) -> String {
        let mut parts = Vec::with_capacity(3);
        parts.push(self.stage.clone());
        if let Some(bps) = self.speed_bps
            && bps > 1024.0
        {
            parts.push(format_speed(bps));
        }
        if let Some(eta) = self.eta_secs {
            parts.push(format!("ETA {}", format_duration(eta)));
        } else if self.elapsed_secs >= 2 {
            parts.push(format_duration(self.elapsed_secs));
        }
        parts.join(" · ")
    }

    /// Format a short single-token badge like `62% · 14s` for narrow row columns.
    #[must_use]
    pub fn compact_label(&self) -> String {
        match (self.percent, self.eta_secs) {
            (Some(p), Some(eta)) => format!("{p:.0}% · {}", format_duration(eta)),
            (Some(p), None) => format!("{p:.0}%"),
            (None, _) if self.elapsed_secs >= 2 => {
                format!("{} · {}", self.stage, format_duration(self.elapsed_secs))
            }
            (None, _) => self.stage.clone(),
        }
    }
}

/// Raw values parsed from a single line of CLI output.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedProgress {
    pub percent: Option<f32>,
    pub bytes_done: Option<f64>,
    pub bytes_total: Option<f64>,
    pub stage: Arc<str>,
}

/// Stateful per-task tracker computing smoothed speed and ETA.
pub struct ProgressTracker {
    started_at: Instant,
    last_emit: Option<Instant>,
    last_sample_at: Instant,
    last_bytes: Option<f64>,
    last_percent: Option<f32>,
    ewma_bps: Option<f64>,
    ewma_pct_per_sec: Option<f64>,
    best_percent: f32,
    current_stage: String,
    saw_percent: bool,
}

impl Default for ProgressTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ProgressTracker {
    #[must_use]
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            started_at: now,
            last_emit: None,
            last_sample_at: now,
            last_bytes: None,
            last_percent: None,
            ewma_bps: None,
            ewma_pct_per_sec: None,
            best_percent: 3.0,
            current_stage: "Starting…".to_string(),
            saw_percent: false,
        }
    }

    /// Feed a parsed CLI progress sample. Returns a snapshot when throttled or changed meaningfully.
    pub fn update(&mut self, parsed: &ParsedProgress, now: Instant) -> Option<ProgressSnapshot> {
        const EWMA_ALPHA: f64 = 0.35;
        let dt = now
            .duration_since(self.last_sample_at)
            .as_secs_f64()
            .max(0.0);

        if let Some(p) = parsed.percent {
            let clamped = p.clamp(0.0, 100.0);
            let lower = parsed.stage.to_ascii_lowercase();
            // Map sub-phase percentages into one single monotonic 0..=98% range
            // so the bar NEVER jumps to 100% early or resets back to 0% between sub-downloads.
            let mapped = if lower.contains("finish") {
                96.0 + (clamped * 0.02)
            } else if lower.contains("install") || lower.contains("upgrad") || lower.contains("remov") {
                80.0 + (clamped * 0.16)
            } else if lower.contains("verif") || lower.contains("extract") {
                72.0 + (clamped * 0.08)
            } else {
                clamped * 0.72
            };
            if mapped > self.best_percent {
                self.best_percent = mapped.min(98.0);
            }
            self.saw_percent = true;

            if dt >= 0.15
                && let Some(prev_p) = self.last_percent
                && mapped > prev_p
            {
                let inst_rate = f64::from(mapped - prev_p) / dt;
                self.ewma_pct_per_sec = Some(match self.ewma_pct_per_sec {
                    Some(prev) => prev * (1.0 - EWMA_ALPHA) + inst_rate * EWMA_ALPHA,
                    None => inst_rate,
                });
            }
            self.last_percent = Some(mapped);
            self.last_sample_at = now;
        }

        if let Some(done) = parsed.bytes_done {
            if dt >= 0.15
                && let Some(prev_b) = self.last_bytes
                && done > prev_b
            {
                let inst_bps = (done - prev_b) / dt;
                self.ewma_bps = Some(match self.ewma_bps {
                    Some(prev) => prev * (1.0 - EWMA_ALPHA) + inst_bps * EWMA_ALPHA,
                    None => inst_bps,
                });
            }
            self.last_bytes = Some(done);
            self.last_sample_at = now;
        }

        self.current_stage = parsed.stage.as_ref().to_string();

        // Throttle UI emissions to ~10 Hz unless reaching 100%.
        let at_end = parsed.percent.is_some_and(|p| p >= 99.9);
        if !at_end
            && let Some(last) = self.last_emit
            && now.duration_since(last).as_millis() < 90
        {
            return None;
        }
        self.last_emit = Some(now);

        let elapsed_secs = now.duration_since(self.started_at).as_secs();
        let elapsed_f = now.duration_since(self.started_at).as_secs_f32();
        if !self.saw_percent {
            let phase_est = self.estimated_phase_percent(elapsed_f);
            if phase_est > self.best_percent {
                self.best_percent = phase_est;
            }
        }
        let stage_label = {
            let phase = self
                .current_stage
                .split_whitespace()
                .next()
                .unwrap_or("Working")
                .trim_end_matches('…');
            format!("{phase} {:.0}%", self.best_percent)
        };
        let eta_secs = self.estimate_eta(parsed.bytes_done, parsed.bytes_total, elapsed_f);
        Some(ProgressSnapshot {
            percent: Some(self.best_percent),
            speed_bps: self.ewma_bps,
            eta_secs,
            elapsed_secs,
            stage: stage_label,
        })
    }

    /// Build a heartbeat snapshot with smooth monotonic phase progress so the bar
    /// always advances cleanly from 3% → 98% with a live ETA (never bouncing back and forth).
    #[must_use]
    pub fn heartbeat(&self, now: Instant) -> ProgressSnapshot {
        let elapsed_secs = now.duration_since(self.started_at).as_secs();
        let elapsed_f = now.duration_since(self.started_at).as_secs_f32();
        let percent = if self.saw_percent {
            self.best_percent
        } else {
            self.estimated_phase_percent(elapsed_f).max(self.best_percent)
        };
        let phase = self
            .current_stage
            .split_whitespace()
            .next()
            .unwrap_or("Working")
            .trim_end_matches('…');
        ProgressSnapshot {
            percent: Some(percent),
            speed_bps: self.ewma_bps,
            eta_secs: self.estimate_eta(self.last_bytes, None, elapsed_f),
            elapsed_secs,
            stage: format!("{phase} {percent:.0}%"),
        }
    }

    fn estimated_phase_percent(&self, elapsed_f: f32) -> f32 {
        let lower = self.current_stage.to_ascii_lowercase();
        let (floor, ceiling, tau) = if lower.contains("finish") {
            (94.0, 99.0, 4.0)
        } else if lower.contains("install") || lower.contains("upgrad") || lower.contains("remov") {
            (72.0, 95.0, 18.0)
        } else if lower.contains("verif") || lower.contains("extract") {
            (60.0, 76.0, 8.0)
        } else if lower.contains("download") {
            (12.0, 62.0, 14.0)
        } else {
            (3.0, 20.0, 7.0)
        };
        (floor + (ceiling - floor) * (1.0 - (-elapsed_f / tau).exp())).clamp(3.0, 99.0)
    }

    fn estimate_eta(
        &self,
        bytes_done: Option<f64>,
        bytes_total: Option<f64>,
        elapsed_f: f32,
    ) -> Option<u64> {
        if let (Some(done), Some(total), Some(bps)) = (bytes_done, bytes_total, self.ewma_bps)
            && bps > 128.0
            && total > done
        {
            let secs = ((total - done) / bps).ceil();
            if secs.is_finite() && (0.0..86_400.0).contains(&secs) {
                return Some(secs as u64);
            }
        }
        if let Some(rate) = self.ewma_pct_per_sec
            && rate > 0.05
            && self.best_percent < 100.0
        {
            let remaining = f64::from(100.0 - self.best_percent);
            let secs = (remaining / rate).ceil();
            if secs.is_finite() && (0.0..86_400.0).contains(&secs) {
                return Some(secs as u64);
            }
        }
        // Fallback ETA once we have a couple seconds of monotonic movement.
        if elapsed_f >= 2.0 && self.best_percent > 5.0 && self.best_percent < 99.0 {
            let avg_rate = f64::from(self.best_percent) / f64::from(elapsed_f);
            if avg_rate > 0.1 {
                let secs = (f64::from(100.0 - self.best_percent) / avg_rate).ceil();
                if secs.is_finite() && (0.0..86_400.0).contains(&secs) {
                    return Some(secs as u64);
                }
            }
        }
        None
    }
}

/// Format bytes/sec into a compact human string (e.g. `12.4 MB/s`).
#[must_use]
pub fn format_speed(bps: f64) -> String {
    if bps >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} GB/s", bps / (1024.0 * 1024.0 * 1024.0))
    } else if bps >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", bps / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KB/s", bps / 1024.0)
    }
}

/// Format seconds into a compact duration (e.g. `18s`, `2m 14s`, `1h 5m`).
#[must_use]
pub fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            format!("{m}m")
        } else {
            format!("{m}m {s}s")
        }
    } else {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        format!("{h}h {m}m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn tracker_computes_byte_speed_and_eta() {
        let mut tracker = ProgressTracker::new();
        let t0 = tracker.started_at;
        let _ = tracker.update(
            &ParsedProgress {
                percent: Some(0.0),
                bytes_done: Some(0.0),
                bytes_total: Some(100.0 * 1024.0 * 1024.0),
                stage: Arc::from("Downloading"),
            },
            t0,
        );
        let snap = tracker
            .update(
                &ParsedProgress {
                    percent: Some(50.0),
                    bytes_done: Some(50.0 * 1024.0 * 1024.0),
                    bytes_total: Some(100.0 * 1024.0 * 1024.0),
                    stage: Arc::from("Downloading 50%"),
                },
                t0 + Duration::from_secs(5),
            )
            .expect("snapshot");

        assert_eq!(snap.percent, Some(36.0));
        assert_eq!(snap.eta_secs, Some(5));
        assert!(snap.speed_bps.unwrap_or(0.0) > 9.0 * 1024.0 * 1024.0);
    }

    #[test]
    fn tracker_never_resets_backward_between_sub_downloads() {
        let mut tracker = ProgressTracker::new();
        let t0 = tracker.started_at;
        let _ = tracker.update(
            &ParsedProgress {
                percent: Some(100.0),
                bytes_done: None,
                bytes_total: None,
                stage: Arc::from("Downloading 100%"),
            },
            t0,
        );
        let after = tracker
            .update(
                &ParsedProgress {
                    percent: Some(5.0),
                    bytes_done: None,
                    bytes_total: None,
                    stage: Arc::from("Downloading 5%"),
                },
                t0 + Duration::from_secs(1),
            )
            .expect("snapshot");
        assert!(after.percent.unwrap_or(0.0) >= 72.0);
    }

    #[test]
    fn duration_and_speed_formatting_are_compact() {
        assert_eq!(format_duration(18), "18s");
        assert_eq!(format_duration(134), "2m 14s");
        assert_eq!(format_speed(12.5 * 1024.0 * 1024.0), "12.5 MB/s");
    }

    #[test]
    fn heartbeat_advances_smoothly_without_exact_percent() {
        let tracker = ProgressTracker::new();
        let early = tracker.heartbeat(tracker.started_at + Duration::from_secs(1));
        let later = tracker.heartbeat(tracker.started_at + Duration::from_secs(8));
        assert!(later.percent.unwrap_or(0.0) > early.percent.unwrap_or(0.0));
    }
}
