//! `zarpa db snapshots|restore` against a mock engine (the console's
//! snapshot and restore routes, as the onboarding plan names them).
use httpmock::MockServer;
use httpmock::prelude::*;
use serde_json::{Value, json};
use std::io::Cursor;
use std::time::Duration;
use zarpa_cli::commands::CliEnv;
use zarpa_cli::commands::db::{self, DbAction, DbArgs};
use zarpa_cli::commands::hosting::Wait;
use zarpa_cli::endpoint::Endpoint;
use zarpa_cli::envfile::ProjectFile;
use zarpa_cli::exit;
use zarpa_cli::http::Secret;
use zarpa_cli::locale::Locale;
use zarpa_cli::proof::Proofs;

const P: &str = "/v1/zarpa/console/projects/shop";

struct World {
    config: tempfile::TempDir,
    dir: tempfile::TempDir,
}

fn world(server: &MockServer) -> World {
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    ProjectFile { endpoint: server.base_url(), project_id: "shop".into(), org_id: "org_ana".into(), pending: false }
        .write(dir.path())
        .unwrap();
    Proofs::new(config.path())
        .record("shop", "org_ana", &Endpoint::parse(&server.base_url()).unwrap(), dir.path())
        .unwrap();
    World { config, dir }
}

impl World {
    fn run(
        &self,
        server: &MockServer,
        action: DbAction,
        json: bool,
        yes: bool,
        typed: Option<&str>,
    ) -> (i32, String, String) {
        let env = CliEnv {
            token: Ok(Secret::new(format!("zat_{}", "b7".repeat(24)))),
            token_endpoint: None,
            endpoint: Some(server.base_url()),
            config_dir: Some(self.config.path().to_path_buf()),
            locale: Locale::En,
        };
        let args = DbArgs {
            action,
            dir: self.dir.path().to_path_buf(),
            project: None,
            endpoint: None,
            json,
            yes,
            interactive: typed.is_some(),
            wait: Wait { interval: Duration::from_millis(1), timeout: Duration::from_millis(200) },
        };
        let mut input = Cursor::new(typed.map(|t| format!("{t}\n")).unwrap_or_default().into_bytes());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = db::run(&args, env, &mut input, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }
}

fn restore(id: &str, status: &str, approval: Option<&str>) -> Value {
    json!({"id": id, "status": status, "source": {"snapshotId": "snap1"}, "approvalId": approval,
        "pauseSeconds": 2.5, "report": {"collections": [{"id": "notes", "before": 3, "after": 10}], "filesMissing": 1}})
}

#[test]
fn snapshots_list_table_and_json() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path(format!("{P}/snapshots"));
        then.status(200).json_body(json!({"total": 2, "snapshots": [
            {"id": "snap2", "kind": "pre_change", "status": "ready", "bytes": 3_145_728, "createdAt": "2026-12-03T10:00:00Z",
             "expiresAt": "2026-12-10T10:00:00Z", "approvalId": "apr1"},
            {"id": "snap1", "kind": "daily", "status": "ready", "bytes": 2048, "createdAt": "2026-12-02T03:00:00Z",
             "expiresAt": "2026-12-09T03:00:00Z", "approvalId": null}
        ]}));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, DbAction::Snapshots, false, false, None);
    assert_eq!(code, exit::OK, "{err}");
    assert!(out.starts_with("ID"), "{out}");
    assert!(
        out.contains("snap2") && out.contains("pre_change") && out.contains("3.0 MB") && out.contains("2.0 KB"),
        "{out}"
    );
    let (code, out, _) = w.run(&server, DbAction::Snapshots, true, false, None);
    assert_eq!(code, exit::OK);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["snapshots"][1]["kind"], "daily");
}

#[test]
fn restore_with_agent_token_prints_approval_and_polls_until_decided() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/me");
        then.status(200).json_body(json!({"agentToken": {"id": "t", "orgId": "org_ana"}}));
    });
    let post = server.mock(|when, then| {
        when.method(POST).path(format!("{P}/restores")).json_body(json!({"snapshotId": "snap1"}));
        then.status(202).json_body(
            json!({"message": "needs approval", "code": 202, "type": "approval_required", "approvalId": "apr9"}),
        );
    });
    // Pending once, then approved.
    let mut pending = server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/orgs/org_ana/approvals");
        then.status(200).json_body(json!([{"id": "apr9", "status": "pending"}]));
    });
    let w = world(&server);
    // First run: the approval stays pending until the wait ends.
    let (code, out, err) =
        w.run(&server, DbAction::Restore { snapshot: Some("snap1".into()), before: None, at: None }, false, true, None);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    post.assert();
    assert!(err.contains("approval apr9"), "{err}");
    assert!(out.contains("still pending"), "{out}");
    pending.delete();
    // Approved: the CLI finds the restore it started and follows it to the end.
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/orgs/org_ana/approvals");
        then.status(200).json_body(json!([{"id": "apr9", "status": "approved"}]));
    });
    server.mock(|when, then| {
        when.method(GET).path(format!("{P}/restores"));
        then.status(200)
            .json_body(json!({"restores": [restore("r1", "done", Some("apr9")), restore("r0", "undone", None)]}));
    });
    let (code, out, err) =
        w.run(&server, DbAction::Restore { snapshot: Some("snap1".into()), before: None, at: None }, false, true, None);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(err.contains("approved") && err.contains("restore r1: done"), "{err}");
    assert!(out.contains("restore r1: done (from snapshot snap1)"), "{out}");
}

#[test]
fn restore_to_a_moment_is_refused_locally_with_the_snapshot_fix() {
    // The engine refuses a moment (403): the CLI says so before any request.
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let w = world(&server);
    for action in [
        DbAction::Restore { snapshot: None, before: Some("chg2".into()), at: None },
        DbAction::Restore { snapshot: None, before: None, at: Some("2026-12-03T14:32:00Z".into()) },
    ] {
        let (code, _, err) = w.run(&server, action, false, true, None);
        assert_eq!(code, exit::USAGE, "{err}");
        assert!(err.contains("Restoring to a moment is not available yet"), "{err}");
        assert!(err.contains("zarpa db snapshots") && err.contains("zarpa db restore --snapshot <id>"), "{err}");
    }
    assert_eq!(any.calls(), 0);
}

#[test]
fn cancel_a_queued_restore() {
    let server = MockServer::start();
    let cancel = server.mock(|when, then| {
        when.method(POST).path(format!("{P}/restores/r1/cancel"));
        then.status(200).json_body(restore("r1", "cancelled", None));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, DbAction::Cancel { restore: Some("r1".into()) }, false, true, None);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    cancel.assert();
    assert!(out.contains("restore r1: cancelled"), "{out}");
    // An agent token: the cancel waits for a person.
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(POST).path(format!("{P}/restores/r1/cancel"));
        then.status(202).json_body(json!({"status": "pending", "approvalId": "ap9"}));
    });
    let w = world(&server);
    let (code, out, _) = w.run(&server, DbAction::Cancel { restore: Some("r1".into()) }, false, true, None);
    assert_eq!(code, exit::OK);
    assert!(out.contains("approval ap9"), "{out}");
    // Without an id: refused before any request.
    let (code, _, err) = w.run(&server, DbAction::Cancel { restore: None }, false, true, None);
    assert_eq!(code, exit::USAGE, "{err}");
}

#[test]
fn undo_requires_restore_id() {
    let server = MockServer::start();
    let any = server.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    let w = world(&server);
    let (code, _, err) = w.run(&server, DbAction::Undo { restore: None }, false, true, None);
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("restore undo <restore id>"), "{err}");
    assert_eq!(any.calls(), 0);
    // With an id: the undo route.
    let server = MockServer::start();
    let undo = server.mock(|when, then| {
        when.method(POST).path(format!("{P}/restores/r1/undo"));
        then.status(200).json_body(restore("r1", "swapping", None));
    });
    server.mock(|when, then| {
        when.method(GET).path(format!("{P}/restores"));
        then.status(200).json_body(json!([restore("r1", "undone", None)]));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, DbAction::Undo { restore: Some("r1".into()) }, false, true, None);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    undo.assert();
    assert!(out.contains("restore r1: undone"), "{out}");
}

#[test]
fn status_shows_pause_seconds_and_report() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path(format!("{P}/restores"));
        then.status(200).json_body(json!({"restores": [restore("r5", "done", None), restore("r4", "failed", None)]}));
    });
    let w = world(&server);
    let (code, out, err) = w.run(&server, DbAction::Status { restore: None }, false, false, None);
    assert_eq!(code, exit::OK, "{err}");
    assert!(out.contains("restore r5: done"), "{out}");
    assert!(out.contains("paused the project for 2.5 s"), "{out}");
    assert!(out.contains("notes: 3 → 10 documents") && out.contains("1 file(s) whose objects are gone"), "{out}");
    assert!(out.contains("zarpa db restore undo r5"), "{out}");
    let (_, out, _) = w.run(&server, DbAction::Status { restore: Some("r4".into()) }, true, false, None);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["restore"]["status"], "failed");
}

#[test]
fn confirmation_requires_typed_project_id_when_interactive() {
    let server = MockServer::start();
    let post = server.mock(|when, then| {
        when.method(POST).path(format!("{P}/restores"));
        then.status(201).json_body(restore("r7", "queued", None));
    });
    server.mock(|when, then| {
        when.method(GET).path(format!("{P}/restores"));
        then.status(200).json_body(json!([restore("r7", "done", None)]));
    });
    let w = world(&server);
    let snap = || DbAction::Restore { snapshot: Some("snap1".into()), before: None, at: None };
    // Wrong id typed: nothing happens.
    let (code, _, err) = w.run(&server, snap(), false, false, Some("shp"));
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("Type the project id") && err.contains("Not restored:"), "{err}");
    assert_eq!(post.calls(), 0);
    // Not a terminal and no --yes: refused.
    let (code, _, err) = w.run(&server, snap(), false, false, None);
    assert_eq!(code, exit::USAGE);
    assert!(err.contains("--yes"), "{err}");
    assert_eq!(post.calls(), 0);
    // The right id: the restore runs.
    let (code, out, err) = w.run(&server, snap(), false, false, Some("shop"));
    assert_eq!(code, exit::OK, "{out}\n{err}");
    post.assert();
}

#[test]
fn after_approval_only_this_approvals_restore_is_followed() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/me");
        then.status(200).json_body(json!({"agentToken": {"id": "t", "orgId": "org_ana"}}));
    });
    server.mock(|when, then| {
        when.method(POST).path(format!("{P}/restores"));
        then.status(202)
            .json_body(json!({"type": "approval_required", "code": 202, "message": "x", "approvalId": "apr_mine"}));
    });
    server.mock(|when, then| {
        when.method(GET).path("/v1/zarpa/console/orgs/org_ana/approvals");
        then.status(200).json_body(json!([{"id": "apr_mine", "status": "approved"}]));
    });
    // Another restore (someone else's, finished) is listed first; this
    // approval's restore has not appeared yet.
    let mut list = server.mock(|when, then| {
        when.method(GET).path(format!("{P}/restores"));
        then.status(200).json_body(json!([restore("r_other", "done", Some("apr_other"))]));
    });
    let w = world(&server);
    let snap = || DbAction::Restore { snapshot: Some("snap1".into()), before: None, at: None };
    let (code, out, err) = w.run(&server, snap(), false, true, None);
    assert_eq!(code, exit::OK, "{out}\n{err}");
    assert!(!out.contains("r_other") && !err.contains("r_other"), "{out}\n{err}");
    assert!(out.contains("has not started yet"), "{out}");
    list.delete();
    server.mock(|when, then| {
        when.method(GET).path(format!("{P}/restores"));
        then.status(200).json_body(json!([
            restore("r_other", "done", Some("apr_other")),
            restore("r_mine", "done", Some("apr_mine"))
        ]));
    });
    let (code, out, err) = w.run(&server, snap(), false, true, None);
    assert_eq!(code, exit::OK, "{err}");
    assert!(out.contains("restore r_mine: done") && !out.contains("r_other"), "{out}");
}
