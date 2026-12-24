use std::time::{Duration, Instant};

use crate::api::LogLevel;

/// Every update goes to `progress(done, total, item)`; about once per `log_every`, and at the end, a line with a
/// time-left estimate goes to `log`.
pub fn stage_progress<'a>(
    mut log: impl FnMut(LogLevel, &str) + 'a,
    mut progress: Option<impl FnMut(usize, usize, &str) + 'a>,
    stage: &'a str,
    noun: &'a str,
    item: &'a str,
    log_every: Duration,
) -> impl FnMut(usize, usize) + 'a {
    let started = Instant::now();
    let mut last_log = started;

    move |done: usize, total: usize| {
        if let Some(progress) = progress.as_mut() {
            progress(done, total, &format!("{item} ({done}/{total})"));
        }
        let now = Instant::now();
        if done < total && now.duration_since(last_log) < log_every {
            return;
        }
        last_log = now;
        let elapsed = now.duration_since(started).as_secs_f64();
        let left = if done == 0 {
            0.0
        } else {
            elapsed / done as f64 * total.saturating_sub(done) as f64
        };
        let percent = done * 100 / total.max(1);
        log(
            LogLevel::Info,
            &format!(
                "{stage}: {done}/{total} {noun} done ({percent}%), {:.0} min elapsed, about {:.0} min left",
                elapsed / 60.0,
                left / 60.0
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_update_reports_progress_and_the_final_update_logs() {
        let mut progress_calls = Vec::new();
        let mut logs = Vec::new();
        {
            let mut report = stage_progress(
                |_, message: &str| logs.push(message.to_string()),
                Some(|done, total, item: &str| {
                    progress_calls.push((done, total, item.to_string()))
                }),
                "previs",
                "clusters",
                "Solving visibility clusters",
                Duration::from_secs(3600),
            );
            report(1, 2);
            report(2, 2);
        }

        assert_eq!(
            progress_calls,
            [
                (1, 2, "Solving visibility clusters (1/2)".to_string()),
                (2, 2, "Solving visibility clusters (2/2)".to_string()),
            ]
        );
        assert_eq!(
            logs.len(),
            1,
            "only the final update logs within the interval"
        );
        assert!(logs[0].starts_with("previs: 2/2 clusters done (100%)"));
    }
}
