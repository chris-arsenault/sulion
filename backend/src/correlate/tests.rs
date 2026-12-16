use super::*;

#[test]
fn fugu_binds_its_transcript_row_as_codex() {
    // The PTY badge reads `fugu`, but the on-disk rollout is Codex-format,
    // so the transcript row stays `codex` and never flaps against the
    // ingester.
    assert_eq!(transcript_agent("fugu"), "codex");
    assert_eq!(transcript_agent("codex"), "codex");
    assert_eq!(transcript_agent("claude-code"), "claude-code");
}

#[test]
/// The shape `hooks/session-start.sh` sends.
fn parse_correlate_msg() {
    let pty = Uuid::new_v4();
    let session = Uuid::new_v4();
    let json = format!(r#"{{"pty_id":"{pty}","session_uuid":"{session}","agent":"claude-code"}}"#);
    let parsed: CorrelateMsg = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.pty_id, pty);
    assert_eq!(parsed.session_uuid, session);
    assert_eq!(parsed.agent, "claude-code");
}

#[test]
/// The shape a hook from before the rename sends. A node releases on its own
/// timer, so this has to keep parsing until no old hook can still be running.
fn parse_correlate_msg_from_a_pre_rename_hook() {
    let pty = Uuid::new_v4();
    let session = Uuid::new_v4();
    let json = format!(r#"{{"pty_id":"{pty}","claude_session_uuid":"{session}"}}"#);
    let parsed: CorrelateMsg = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.pty_id, pty);
    assert_eq!(parsed.session_uuid, session);
    assert_eq!(parsed.agent, "claude-code");
}

#[test]
fn parse_runtime_msg() {
    let pty = Uuid::new_v4();
    let json = format!(r#"{{"pty_id":"{pty}","agent":"codex","event":"running"}}"#);
    let parsed: SocketMsg = serde_json::from_str(&json).unwrap();
    match parsed {
        SocketMsg::Runtime(msg) => {
            assert_eq!(msg.pty_id, pty);
            assert_eq!(msg.agent, "codex");
            assert!(matches!(msg.event, RuntimeEvent::Running));
            assert_eq!(msg.exit_code, None);
        }
        SocketMsg::Correlate(_) => panic!("parsed runtime as correlate"),
        SocketMsg::Control(_) | SocketMsg::Project { .. } => panic!("parsed runtime as control"),
    }
}

#[test]
fn parse_control_msg() {
    let raw = r#"{"pty_id":"00000000-0000-0000-0000-000000000001","control":{"command":"activity_set","state":"working","summary":"schema","reason":null}}"#;
    let msg: SocketMsg = serde_json::from_str(raw).unwrap();
    assert!(matches!(
        msg,
        SocketMsg::Control(msg) if matches!(msg.control,
            ControlRequest::ActivitySet {
                state: crate::activity::ActivityState::Working,
                ..
            }
        )
    ));
}
