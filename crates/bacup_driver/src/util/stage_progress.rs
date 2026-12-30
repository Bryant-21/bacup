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
    let mut last_done = 0;

    move |done: usize, total: usize| {
        if let Some(progress) = progress.as_mut() {
            progress(done, total, &format!("{item} ({done}/{total})"));
        }
        let now = Instant::now();
        if done < total && now.duration_since(last_log) < log_every {
            return;
        }
        let elapsed = now.duration_since(started);
        let left = time_left(elapsed, now.duration_since(last_log), done, done.saturating_sub(last_done), total);
        (last_log, last_done) = (now, done);
        let percent = done * 100 / total.max(1);
        log(
            LogLevel::Info,
            &format!("{stage}: {done}/{total} {noun} done ({percent}%), {:.0} min elapsed{left}", elapsed.as_secs_f64() / 60.0),
        );
    }
}

/// Goes by the slower of the whole run and the time since the last line: items differ a thousandfold in size, and a few
/// large ones at the end would otherwise always be "0 min" away. Says nothing before a twentieth is done.
fn time_left(elapsed: Duration, recent: Duration, done: usize, recent_done: usize, total: usize) -> String {
    if done >= total || done * 20 < total {
        return String::new();
    }
    let per_item = (elapsed.as_secs_f64() / done as f64).max(recent.as_secs_f64() / recent_done.max(1) as f64);
    let minutes = per_item * (total - done) as f64 / 60.0;
    if minutes < 1.0 { ", under a minute left".to_string() } else { format!(", about {minutes:.0} min left") }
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

    #[test]
    fn a_slow_tail_is_not_minutes_from_done() {
        let minutes = |m: u64| Duration::from_secs(m * 60);
        assert_eq!(time_left(minutes(4), minutes(1), 1, 1, 7495), "", "one item says nothing about the rest");
        assert_eq!(time_left(minutes(19), minutes(1), 3752, 140, 7495), ", about 27 min left");
        assert_eq!(time_left(minutes(39), minutes(1), 7457, 2, 7495), ", about 19 min left");
        assert_eq!(time_left(minutes(39), minutes(1), 7490, 500, 7495), ", under a minute left");
    }
}
