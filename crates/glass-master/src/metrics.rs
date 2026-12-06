//! In-process Prometheus metrics for the control plane.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Mutex;

const BUCKETS: [f64; 12] = [
    0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0,
];

#[derive(Debug, Default)]
struct Histogram {
    buckets: [u64; BUCKETS.len()],
    sum: f64,
    count: u64,
}

impl Histogram {
    fn observe(&mut self, value: f64) {
        if !value.is_finite() {
            return;
        }
        let value = value.max(0.0);
        self.sum += value;
        self.count += 1;
        for (idx, bound) in BUCKETS.iter().enumerate() {
            if value <= *bound {
                self.buckets[idx] += 1;
            }
        }
    }

    fn render_into(&self, out: &mut String, name: &str, labels: &[(&str, &str)]) {
        let base: Vec<(&str, String)> = labels
            .iter()
            .map(|(key, value)| (*key, (*value).to_owned()))
            .collect();
        for (idx, bound) in BUCKETS.iter().enumerate() {
            let mut with_le = base.clone();
            with_le.push(("le", format!("{bound}")));
            let _ = writeln!(
                out,
                "{name}_bucket{{{}}} {}",
                format_labels(&with_le),
                self.buckets[idx]
            );
        }
        let mut with_inf = base.clone();
        with_inf.push(("le", "+Inf".to_owned()));
        let _ = writeln!(
            out,
            "{name}_bucket{{{}}} {}",
            format_labels(&with_inf),
            self.count
        );
        let base_text = format_labels(&base);
        let _ = writeln!(out, "{name}_sum{{{base_text}}} {}", self.sum);
        let _ = writeln!(out, "{name}_count{{{base_text}}} {}", self.count);
    }
}

/// Counters and histograms exposed by `/metrics`.
#[derive(Debug, Default)]
pub struct Metrics {
    tasks_total: Mutex<BTreeMap<(String, String, String), u64>>,
    task_durations: Mutex<BTreeMap<(String, String, String), Histogram>>,
    queue_wait: Mutex<Histogram>,
}

impl Metrics {
    /// Records one finished task.
    pub fn record_task(&self, source: &str, task_type: &str, status: &str, duration_ms: u64) {
        let key = (source.to_owned(), task_type.to_owned(), status.to_owned());
        if let Ok(mut total) = self.tasks_total.lock() {
            *total.entry(key.clone()).or_default() += 1;
        }
        if let Ok(mut durations) = self.task_durations.lock() {
            durations
                .entry(key)
                .or_default()
                .observe(duration_ms as f64 / 1000.0);
        }
    }

    /// Records the time a task waited in the queue before being leased.
    pub fn record_queue_wait(&self, seconds: f64) {
        if let Ok(mut histogram) = self.queue_wait.lock() {
            histogram.observe(seconds);
        }
    }

    /// Renders all metrics in Prometheus text exposition format.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        if let Ok(total) = self.tasks_total.lock()
            && !total.is_empty()
        {
            out.push_str("# HELP glass_tasks_total Finished tasks by source, type, and outcome.\n");
            out.push_str("# TYPE glass_tasks_total counter\n");
            for ((source, task_type, status), value) in total.iter() {
                let labels = [
                    ("source", source.as_str()),
                    ("task_type", task_type.as_str()),
                    ("status", status.as_str()),
                ];
                let _ = writeln!(
                    out,
                    "glass_tasks_total{{{}}} {value}",
                    format_label_pairs(&labels)
                );
            }
        }
        if let Ok(durations) = self.task_durations.lock()
            && !durations.is_empty()
        {
            out.push_str("# HELP glass_task_duration_seconds Task wall time.\n");
            out.push_str("# TYPE glass_task_duration_seconds histogram\n");
            for ((source, task_type, status), histogram) in durations.iter() {
                histogram.render_into(
                    &mut out,
                    "glass_task_duration_seconds",
                    &[
                        ("source", source),
                        ("task_type", task_type),
                        ("status", status),
                    ],
                );
            }
        }
        if let Ok(wait) = self.queue_wait.lock()
            && wait.count > 0
        {
            out.push_str("# HELP glass_queue_wait_seconds Time from enqueue to lease.\n");
            out.push_str("# TYPE glass_queue_wait_seconds histogram\n");
            wait.render_into(&mut out, "glass_queue_wait_seconds", &[]);
        }
        out
    }
}

fn format_label_pairs(labels: &[(&str, &str)]) -> String {
    labels
        .iter()
        .map(|(key, value)| format!("{key}=\"{}\"", escape_label(value)))
        .collect::<Vec<_>>()
        .join(",")
}

fn format_labels(labels: &[(&str, String)]) -> String {
    labels
        .iter()
        .map(|(key, value)| format!("{key}=\"{}\"", escape_label(value)))
        .collect::<Vec<_>>()
        .join(",")
}

fn escape_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_counters_and_cumulative_buckets() {
        let metrics = Metrics::default();
        metrics.record_task("demo-market", "list", "ok", 1_500);
        metrics.record_task("demo-market", "list", "ok", 200);
        metrics.record_queue_wait(0.3);

        let text = metrics.render();
        assert!(text.contains(
            "glass_tasks_total{source=\"demo-market\",task_type=\"list\",status=\"ok\"} 2"
        ));
        assert!(text.contains(
            "glass_task_duration_seconds_bucket{source=\"demo-market\",task_type=\"list\",status=\"ok\",le=\"2.5\"} 2"
        ));
        assert!(text.contains(
            "glass_task_duration_seconds_count{source=\"demo-market\",task_type=\"list\",status=\"ok\"} 2"
        ));
        assert!(text.contains("glass_queue_wait_seconds_count{} 1"));
    }
}
