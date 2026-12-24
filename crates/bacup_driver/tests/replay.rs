use bacup_driver::*;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/smoke_run.ndjson");

fn collect(handle: RunHandle) -> Vec<RunEvent> {
    handle.events.iter().collect()
}

#[test]
fn replays_fixture_in_order_and_ends_with_complete() {
    let driver = FakeDriver::from_file(FIXTURE).unwrap();
    let events = collect(driver.start_run(RunRequest::default()).unwrap());
    assert_eq!(events.len(), 10);
    assert!(matches!(&events[0], RunEvent::Status { message } if message == "Starting conversion"));
    let RunEvent::PhaseComplete { data } = &events[3] else { panic!("{:?}", events[3]) };
    assert_eq!(
        (data.phase_name.as_str(), data.status, data.elapsed_seconds),
        ("Prepare Conversion", PhaseStatus::Completed, Some(1.5))
    );
    let RunEvent::Log(warning) = &events[6] else { panic!("{:?}", events[6]) };
    assert_eq!(warning.level, LogLevel::Warn);
    assert_eq!(events.iter().filter(|e| e.is_terminal()).count(), 1);
    let RunEvent::Complete { mod_path, summary } = events.last().unwrap() else { panic!() };
    assert_eq!(mod_path.to_str(), Some("C:/mods/SeventySix"));
    assert!(summary.deployed && summary.exit_code == 0 && !summary.cancelled);
    assert_eq!(summary.companion_deployed, ["B21_TalesFromAppalachia"]);
}

#[test]
fn second_run_is_busy_until_the_first_ends() {
    let driver = FakeDriver::from_file(FIXTURE).unwrap().realtime(true);
    let handle = driver.start_run(RunRequest::default()).unwrap();
    assert!(matches!(driver.start_run(RunRequest::default()), Err(DriverError::Busy)));
    let _ = collect(handle);
    // The worker clears the flag right after its last send.
    for _ in 0..100 {
        if driver.start_run(RunRequest::default()).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("driver stayed busy");
}

#[test]
fn cancel_ends_the_stream_with_a_cancelled_report() {
    let driver = FakeDriver::from_file(FIXTURE).unwrap();
    let handle = driver.start_run(RunRequest::default()).unwrap();
    handle.cancel.cancel();
    let events = collect(handle);
    let RunEvent::Complete { summary, .. } = events.last().unwrap() else { panic!() };
    assert!(summary.cancelled && summary.exit_code != 0);
}

#[test]
fn bad_line_reports_its_number() {
    let err = FakeDriver::from_ndjson("{\"type\":\"status\",\"message\":\"x\"}\n{\"type\":\"nope\"}")
        .err()
        .unwrap();
    assert!(err.to_string().contains("line 2"), "{err}");
}
