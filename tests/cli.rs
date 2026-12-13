use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

fn run(args: &[&str], input: &str) -> Output {
    run_mode(args, input, "modern")
}
fn run_mode(args: &[&str], input: &str, mode: &str) -> Output {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("fake orca");
    fs::write(&path,r#"#!/bin/sh
set -eu
case "$*" in
 "agent send "*|"orchestration send "*|"bot item comment "*) echo attempted >>"$LOG" ;;
esac
test "$PWD" = /
case "$*" in
 *secret*) exit 22 ;;
 *" --environment lab --json") ;;
 *) exit 23 ;;
esac
case "$*" in
 "agent-context "*)
 case "$MODE" in
 broken) exit 5 ;;
 malformed) echo '{'; exit 0 ;;
 absent) echo '{"commands":[]}'; exit 0 ;;
 legacy) echo '{"commands":[{"usage":"orca agent send <id> <text>","flags":["text","now","retry-request"]}]}'; exit 0 ;;
 direct) echo '{"commands":[{"usage":"orca agent send <id>","flags":["text-file"]}]}'; exit 0 ;;
 *) echo '{"commands":[{"usage":"orca agent send <id>","flags":["text-file","retry-request","now"]},{"usage":"orca agent wait <id>","flags":["timeout"]},{"usage":"orca orchestration send --subject","flags":["chat","body-file","retry-request"]}]}'; exit 0 ;;
 esac ;;
 "bot list "*) data='{"bots":[{"name":"A"},{"name":"B","server":"remote"},{"name":"C"}]}' ;;
 "bot chats --bot A --all "*) data='{"chats":[{"id":"home","home":true,"title":"Home"},{"id":"other","title":"Second"}]}' ;;
 "bot chats --bot C --all "*) data='{"chats":[]}' ;;
 "bot item list --bot C "*) data='{"items":[{"number":1,"uid":"u2","status":"done"}]}' ;;
 "agent send orca_session_id:other --text-file - "*)
 test "$(cat)" = "secret"
 case "$MODE" in
 corrupt) echo '{'; exit 0 ;;
 empty) echo '{"ok":true}'; exit 0 ;;
 rejected) echo '{"ok":false,"error":{"code":"invalid_argument","message":"rejected"}}'; exit 1 ;;
 esac
 data='{"requestId":"r2"}' ;;
 "agent list "*) data='{"agents":[{"orcaSessionId":"home","state":"working"}]}' ;;
 "bot item list --bot A "*) data='{"items":[{"number":1,"uid":"u1","status":"needs-you"}]}' ;;
 "orchestration gate-list "*) data='{"gates":[{"id":"g","status":"pending"}]}' ;;
 "agent send orca_session_id:home --text-file - --now --retry-request r1 "*)
 test "$(cat)" = "secret"
 data='{"requestId":"r1"}' ;;
 "agent send orca_session_id:home --text-file - --now "*)
 test "$(cat)" = "secret"
 echo '{"ok":false,"error":{"message":"unknown","data":{"requestId":"r1"}}}'
 exit 1 ;;
 "agent wait r1 --timeout 60 "*) data='{"status":"done"}' ;;
 "agent read orca_session_id:home --limit 100 "*) data='{"entries":[{"text":"answer"}]}' ;;
 "orchestration send --to bot:A --chat new --type handoff --subject Orcabots --body-file - "*|"bot item comment u1 --text-file - "*)
 test "$(cat)" = "secret
二行目"
 data='{}' ;;
 *) exit 25 ;;
esac
printf '{"ok":true,"result":%s}\n' "$data"
"#).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orcabots"));
    let log = dir.path().join("writes");
    if mode == "shell" {
        cmd.env_remove("ORCA_AGENT_SESSION_ID")
            .env_remove("ORCA_TERMINAL_HANDLE");
    } else {
        cmd.env("ORCA_AGENT_SESSION_ID", "fake");
    }
    let mut p = cmd
        .env("LOG", &log)
        .env("MODE", mode)
        .env("ORCA_CLI_COMMAND", "missing")
        .env("ORCA_ENVIRONMENT", "wrong")
        .arg("--orca-bin")
        .arg(path)
        .args(["--env", "lab"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    p.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let output = p.wait_with_output().unwrap();
    if matches!(
        mode,
        "legacy" | "absent" | "malformed" | "broken" | "direct" | "shell"
    ) {
        assert!(!log.exists(), "unexpected mutation for {args:?} in {mode}");
    }
    output
}
#[test]
fn inbox_order_and_remote() {
    let out = run(&["inbox", "--json"], "");
    assert!(out.status.success(), "{out:?}");
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["warnings"], serde_json::json!([]));
    for (i, state) in ["needs-you", "pending", "working", "idle", "server"]
        .iter()
        .enumerate()
    {
        assert_eq!(data["rows"][i]["state"], *state);
    }
    for (name, uid) in [("A", "u1"), ("C", "u2")] {
        assert!(
            data["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["bot"]["name"] == name && r["target"]["Item"]["uid"] == uid)
        );
    }
    assert!(!run(&["ask", "B", "secret"], "").status.success());
}
#[test]
fn replay_and_observe() {
    let first = run(&["ask", "A", "--now"], "secret");
    assert!(!first.status.success());
    assert!(String::from_utf8_lossy(&first.stderr).contains("--retry-request r1"));
    let out = run(
        &["ask", "A", "--now", "--retry-request", "r1", "--wait"],
        "secret",
    );
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("answer"));
}
#[test]
fn multiline_stdin() {
    for args in [&["ask", "A", "--chat", "new"][..], &["reply", "u1"]] {
        let out = run(args, "secret\n二行目");
        assert!(out.status.success(), "{out:?}");
    }
}
#[test]
fn unsupported_or_unknown_never_writes() {
    for mode in ["legacy", "absent", "malformed", "broken", "direct"] {
        for flags in [
            &[][..],
            &["--now"],
            &["--wait"],
            &["--now", "--wait"],
            &["--retry-request", "old"],
        ] {
            if mode == "direct" && flags.is_empty() {
                continue;
            }
            let mut args = vec!["ask", "A", "message"];
            args.extend(flags);
            let out = run_mode(&args, "", mode);
            assert!(!out.status.success(), "{out:?}");
        }
    }
    for flags in [&["--mail"][..], &["--chat", "new"]] {
        let mut args = vec!["ask", "A", "message"];
        args.extend(flags);
        let out = run_mode(&args, "", "shell");
        assert!(!out.status.success());
    }
}
#[test]
fn explicit_chat_and_unknown_outcomes() {
    let args = ["ask", "A", "--chat", "other"];
    let out = run(&args, "secret");
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("r2"));
    for mode in ["corrupt", "empty", "rejected"] {
        let out = run_mode(&args, "secret", mode);
        assert!(!out.status.success());
        let msg = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            msg.contains("Delivery unknown"),
            mode != "rejected",
            "{msg}"
        );
        assert!(!msg.contains("--retry-request"));
    }
}
