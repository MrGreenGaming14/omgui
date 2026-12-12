use super::*;
use serde_json::json;

const GROUP: &str = "/user.slice/user-1000.slice/user@1000.service/app.slice/omgui-work-123-0123456789abcdef.scope/work/29";

fn record(group: &str, timestamp: u64) -> String {
    json!({
        "_SYSTEMD_UNIT": "systemd-oomd.service", "_COMM": "systemd-oomd",
        "__MONOTONIC_TIMESTAMP": timestamp.to_string(),
        "MESSAGE": format!("Killed {group} due to memory pressure for /user.slice being 76.25% > 50.00% for > 20s with reclaim activity"),
    }).to_string()
}

fn killed() -> Observation {
    Observation { exited: Some(10_000_000), app_requested: false, kernel_kills: Some((0, 0)) }
}

fn fixture(command: &str, output: &str) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", command, "fixture", output]);
    cmd
}

#[tokio::test]
async fn exact_oomd_kill_survives_zero_kernel_oom_kills_and_a_delayed_journal_record() {
    let log = format!("{}\n{}\n", record("/other/work/29", 9_999_999), record(GROUP, 10_020_000));
    let journal = read_journal(fixture("printf '%s' \"$1\"", &log));
    let cause = killed().resolve(Some(GROUP), Some(9_000_000), None, journal).await;
    assert_eq!(cause, ExitCause::SystemdOomd);
    let error = super::super::RpcError::Exited {
        status: Some(std::os::unix::process::ExitStatusExt::from_raw(libc::SIGKILL)),
        stderr: "unrelated private output".into(), stream_failure: None, cause,
    };
    let startup = crate::kit::rpc::startup_error("omp", "ready", error);
    assert!(startup.msg.contains("systemd-oomd") && startup.msg.contains("memory pressure"));
    assert!(!startup.msg.contains(GROUP) && !startup.msg.contains("private"));
}

#[tokio::test]
async fn uncorroborated_kills_never_inherit_a_nearby_oomd_victim() {
    let matched = record(GROUP, 9_999_999);
    for log in [
        String::new(), "not a record".into(), record("29", 9_999_999),
        record(&format!("{GROUP}0"), 9_999_999), record(&format!("{GROUP}/subgroup"), 9_999_999),
        record(GROUP.strip_suffix("/29").unwrap(), 9_999_999), record(&GROUP.replace("012345", "112345"), 9_999_999),
        record(GROUP, 7_000_000), record(GROUP, 10_500_001),
        matched.replace("_SYSTEMD_UNIT", "SYSLOG_IDENTIFIER"), matched.replace("_COMM", "OTHER"),
        matched.replace("systemd-oomd.service", "user.service"), matched.replace("__MONOTONIC_TIMESTAMP", "__REALTIME_TIMESTAMP"),
        matched.replace("Killed ", "Marked "), matched.replace("Killed ", "Would have Killed "),
        matched.replace("due to memory pressure", "in a simulation"),
    ] {
        let cause = killed().resolve(Some(GROUP), Some(1_000_000), None, async { Some(log.as_bytes().to_vec()) }).await;
        assert_eq!(cause, ExitCause::UnknownKill, "{log}");
    }
    // A very short-lived launch must not consume another record inside the
    // exit-time tolerance, even for the exact same leaf.
    let before_launch = async { Some(matched.into_bytes()) };
    assert_eq!(killed().resolve(Some(GROUP), Some(10_000_000), None, before_launch).await, ExitCause::UnknownKill);
    assert_eq!(killed().resolve(Some(GROUP), Some(1), None, async { None }).await, ExitCause::UnknownKill);
    for (group, launch) in [(None, Some(1)), (Some(GROUP), None), (Some(GROUP), Some(10_000_001))] {
        assert_eq!(killed().resolve(group, launch, None, async { panic!("no usable identity or interval") }).await, ExitCause::UnknownKill);
    }
}

#[tokio::test]
async fn app_stops_win_and_a_local_kernel_oom_is_not_an_oomd_kill() {
    let mut observed = killed();
    observed.kernel_kills = Some((4, 4));
    assert_eq!(observed.resolve(Some(GROUP), Some(1), None, async { None }).await, ExitCause::UnknownKill);
    observed.kernel_kills = Some((4, 5));
    assert_eq!(observed.resolve(Some(GROUP), Some(1), None, async { None }).await, ExitCause::KernelOomInGroup);
    assert_eq!(observed.resolve(Some(GROUP), Some(1), Some(ExitCause::StreamCleanup), async {
        panic!("an OMGUI-initiated cleanup needs no journal")
    }).await, ExitCause::StreamCleanup);
    observed.app_requested = true;
    assert_eq!(observed.resolve(Some(GROUP), Some(1), Some(ExitCause::StreamCleanup), async {
        panic!("no journal on app shutdown, including when stream cleanup races a Process Manager stop")
    }).await, ExitCause::AppShutdown);
}

#[tokio::test]
async fn journal_failures_and_oversized_output_discard_even_a_valid_prefix() {
    let row = record(GROUP, 9_999_999);
    for command in ["printf '%s\\n' \"$1\"; exit 1", "printf '%s\\n%65536s' \"$1\" ''", "printf '%s\\n' \"$1\"; exec sleep 5"] {
        assert!(read_journal(fixture(command, &row)).await.is_none());
    }
}
