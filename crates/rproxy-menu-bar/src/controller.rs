use std::env;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::cli::{Action, Cli, ProcessError};
use crate::status::{
    Freshness, MAX_OBSERVATION_AGE_MS, PREVIEW_ENV, Preview, ServiceState, Snapshot, StatusState,
    StatusView,
};

#[derive(Clone)]
enum Source {
    Cli(Cli),
    Preview(Preview),
    Unavailable,
}

#[derive(Clone)]
pub struct Controller {
    source: Source,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    status: StatusState,
    visible: bool,
    generation: u64,
    reading: bool,
    refresh_after_action: bool,
    pending: Option<Action>,
    feedback: Option<Feedback>,
}

#[derive(Debug, Serialize)]
pub struct PanelView {
    #[serde(flatten)]
    pub status: StatusView,
    pub allowed_actions: &'static [Action],
    pub pending: Option<Action>,
    #[serde(skip)]
    pub fresh_for: Option<Duration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback: Option<Feedback>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Feedback {
    pub kind: FeedbackKind,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackKind {
    Success,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActionError {
    Disabled,
    Busy,
    Unconfirmed,
}

impl fmt::Display for ActionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Disabled => "Service controls are unavailable.",
            Self::Busy => "A service action is already running.",
            Self::Unconfirmed => "The available service status does not allow this action.",
        })
    }
}

impl std::error::Error for ActionError {}

impl Controller {
    pub fn from_env() -> Result<Self, &'static str> {
        if let Some(value) = env::var_os(PREVIEW_ENV) {
            let preview = Preview::parse(&value)?;
            return Ok(Self::new(Source::Preview(preview), move || {
                preview.now_ms()
            }));
        }
        let source =
            Cli::resolve(env::var_os("PATH").as_deref()).map_or(Source::Unavailable, Source::Cli);
        Ok(Self::new(source, unix_ms))
    }

    fn new(source: Source, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self {
            source,
            clock: Arc::new(clock),
            state: Arc::new(Mutex::new(State::default())),
        }
    }

    pub fn view(&self) -> PanelView {
        let state = self.state.lock().unwrap();
        let now = (self.clock)();
        let status = state.status.view(now);
        let allowed_actions = self.allowed_actions(&state, &status);
        let fresh_for = status
            .age_ms
            .filter(|&age| age <= MAX_OBSERVATION_AGE_MS && matches!(self.source, Source::Cli(_)))
            .map(|age| {
                let service = MAX_OBSERVATION_AGE_MS + 1 - age;
                let usage = status
                    .quota
                    .as_ref()
                    .filter(|quota| quota.current)
                    .and_then(|quota| quota.expires_at_ms)
                    .and_then(|at| at.checked_sub(now))
                    .filter(|delay| *delay > 0);
                Duration::from_millis(usage.map_or(service, |delay| delay.min(service)))
            });
        PanelView {
            status,
            allowed_actions,
            pending: state.pending,
            fresh_for,
            feedback: state.feedback.clone(),
        }
    }

    pub fn set_visible(&self, visible: bool) {
        self.state.lock().unwrap().visible = visible;
    }

    /// Schedule one read while visible, or after a lifecycle child has exited.
    pub fn begin_refresh(&self) -> Option<ReadJob> {
        let mut state = self.state.lock().unwrap();
        if state.reading || !(state.visible || state.refresh_after_action) {
            return None;
        }
        state.reading = true;
        state.refresh_after_action = false;
        Some(ReadJob {
            controller: self.clone(),
            generation: state.generation,
        })
    }

    pub fn request_action(&self, action: Action) -> Result<ActionJob, ActionError> {
        let Source::Cli(cli) = &self.source else {
            return Err(ActionError::Disabled);
        };
        let mut state = self.state.lock().unwrap();
        if state.pending.is_some() {
            return Err(ActionError::Busy);
        }
        let status = state.status.view((self.clock)());
        if !self.allowed_actions(&state, &status).contains(&action) {
            return Err(ActionError::Unconfirmed);
        }
        state.pending = Some(action);
        state.feedback = None;
        state.generation += 1;
        state.status.update(None);
        Ok(ActionJob {
            controller: self.clone(),
            cli: cli.clone(),
            action,
        })
    }

    fn allowed_actions(&self, state: &State, status: &StatusView) -> &'static [Action] {
        if !matches!(self.source, Source::Cli(_))
            || state.pending.is_some()
            || status.freshness != Freshness::Fresh
        {
            return &[];
        }
        match status.service {
            ServiceState::Stopped => &[Action::Start],
            ServiceState::Failed if status.can_start => &[Action::Start],
            ServiceState::Running => &[Action::Stop, Action::Restart],
            _ => &[],
        }
    }
}

pub struct ReadJob {
    controller: Controller,
    generation: u64,
}

impl ReadJob {
    /// Returns true if an action completed while this read was in flight.
    pub async fn run(self) -> bool {
        let snapshot = match &self.controller.source {
            Source::Cli(cli) => cli.read_status().await.ok(),
            Source::Preview(preview) => preview.snapshot(),
            Source::Unavailable => None,
        };
        self.finish(snapshot)
    }

    fn finish(self, snapshot: Option<Snapshot>) -> bool {
        let mut state = self.controller.state.lock().unwrap();
        state.reading = false;
        if state.generation == self.generation {
            state.status.update(snapshot);
        }
        state.refresh_after_action
    }
}

pub struct ActionJob {
    controller: Controller,
    cli: Cli,
    action: Action,
}

impl ActionJob {
    /// Run on a worker thread. Returns true if the host can start the post-exit read now.
    pub fn run(self) -> bool {
        let result = self.cli.run_action(self.action);
        self.finish(result)
    }

    fn finish(self, result: Result<(), ProcessError>) -> bool {
        let mut state = self.controller.state.lock().unwrap();
        state.generation += 1;
        state.status.update(None);
        state.pending = None;
        state.feedback = Some(feedback(self.action, result));
        state.refresh_after_action = true;
        !state.reading
    }
}

fn feedback(action: Action, result: Result<(), ProcessError>) -> Feedback {
    let name = match action {
        Action::Start => "Start",
        Action::Stop => "Stop",
        Action::Restart => "Restart",
    };
    let (kind, message) = match result {
        Ok(()) => (FeedbackKind::Success, format!("{name} command accepted.")),
        Err(error) => {
            let detail = match error {
                ProcessError::Launch => "Could not launch rproxy".into(),
                ProcessError::Wait => "Could not wait for rproxy".into(),
                ProcessError::Exit(Some(code)) => format!("rproxy exited with code {code}"),
                ProcessError::Exit(None) => "rproxy exited without a status code".into(),
            };
            (
                FeedbackKind::Error,
                format!("{name} failed. {detail}. Check status before retrying."),
            )
        }
    };
    Feedback { kind, message }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::status::parse_status;
    use serde_json::json;

    const NOW_MS: u64 = 1_800_000_000_000;

    fn test_controller() -> (tempfile::TempDir, Controller, Arc<AtomicU64>) {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("rproxy");
        fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
        let cli = Cli::resolve_with_fallbacks(Some(directory.path().as_os_str()), &[]).unwrap();
        let clock = Arc::new(AtomicU64::new(NOW_MS));
        let reading_clock = Arc::clone(&clock);
        let controller = Controller::new(Source::Cli(cli), move || {
            reading_clock.load(Ordering::Relaxed)
        });
        (directory, controller, clock)
    }

    fn snapshot(service: &str, observed_at_ms: u64) -> Snapshot {
        let status = json!({
            "schema_version": 1,
            "observed_at_ms": observed_at_ms,
            "service": { "state": service },
            "quota": { "freshness": "future-quota-enum", "observed_at_ms": NOW_MS }
        });
        parse_status(&serde_json::to_vec(&status).unwrap()).unwrap()
    }

    fn apply(controller: &Controller, input: serde_json::Value) {
        let snapshot = parse_status(&serde_json::to_vec(&input).unwrap()).ok();
        controller.begin_refresh().unwrap().finish(snapshot);
    }

    #[test]
    fn service_action_matrix() {
        let (_temporary, controller, _) = test_controller();
        controller.set_visible(true);
        assert!(controller.view().allowed_actions.is_empty());
        for (service, allowed) in [
            ("stopped", &[Action::Start][..]),
            ("starting", &[]),
            ("running", &[Action::Stop, Action::Restart]),
            ("recovering", &[]),
            ("running", &[Action::Stop, Action::Restart]),
            ("recovering", &[]),
            ("failed", &[]),
            ("unknown", &[]),
        ] {
            apply(
                &controller,
                json!({
                    "schema_version":1,"observed_at_ms":NOW_MS-10_000,
                    "service":{"state":service,"last_failure":{"code":"unexpected_exit","at_ms":NOW_MS-20_000}}
                }),
            );
            let view = controller.view();
            assert_eq!(view.allowed_actions, allowed);
            let value = serde_json::to_value(view).unwrap();
            assert_eq!(value["service"], service);
            assert_eq!(value["last_failure"]["code"], "unexpected_exit");
            assert_eq!(value["last_failure"]["at_ms"], NOW_MS - 20_000);
        }
        apply(
            &controller,
            json!({"schema_version":1,"observed_at_ms":NOW_MS,"service":{"state":"running"}}),
        );
        apply(&controller, json!({"service":"broken"}));
        let unavailable = controller.view();
        assert!(unavailable.allowed_actions.is_empty());
        assert!(unavailable.status.last_known);
    }

    #[test]
    fn retry_needs_fresh_explicit_permission_on_failure() {
        let (_temporary, controller, clock) = test_controller();
        controller.set_visible(true);
        for (service, permission) in [
            ("failed", json!(false)),
            ("failed", json!("true")),
            ("failed", json!(null)),
            ("recovering", json!(true)),
            ("starting", json!(true)),
            ("unknown", json!(true)),
        ] {
            apply(
                &controller,
                json!({"schema_version":1,"observed_at_ms":NOW_MS,
                       "service":{"state":service,"can_start":permission}}),
            );
            assert!(controller.view().allowed_actions.is_empty());
            assert!(matches!(
                controller.request_action(Action::Start),
                Err(ActionError::Unconfirmed)
            ));
        }
        let failed = json!({"schema_version":1,"observed_at_ms":NOW_MS,
                            "service":{"state":"failed","can_start":true}});
        apply(&controller, failed.clone());
        assert_eq!(controller.view().allowed_actions, [Action::Start]);
        for now in [NOW_MS - 1, NOW_MS + 10_001] {
            clock.store(now, Ordering::Relaxed);
            assert!(controller.view().allowed_actions.is_empty());
            assert!(matches!(
                controller.request_action(Action::Start),
                Err(ActionError::Unconfirmed)
            ));
        }
        clock.store(NOW_MS, Ordering::Relaxed);
        controller.begin_refresh().unwrap().finish(None);
        assert!(controller.view().allowed_actions.is_empty());
        apply(&controller, failed);
        let retry = controller.request_action(Action::Start).unwrap();
        assert!(controller.view().allowed_actions.is_empty());
        retry.finish(Ok(()));
        assert!(controller.view().allowed_actions.is_empty());
    }

    #[test]
    fn quota_expires_during_read() {
        let (_temporary, controller, clock) = test_controller();
        controller.set_visible(true);
        apply(
            &controller,
            json!({
                "schema_version":1,"observed_at_ms":NOW_MS,"service":{"state":"running"},
                "quota":{"freshness":"unavailable","observed_at_ms":null,"expires_at_ms":NOW_MS+50,
                "targets":[{"alias":"smart","provider":"meridian","list":"main","position":1,
                "freshness":"unavailable","observed_at_ms":null,"waiting_for_usage":true,"windows":[]}]}
            }),
        );
        let read = controller.begin_refresh().unwrap();
        let view = controller.view();
        assert_eq!(view.fresh_for, Some(Duration::from_millis(50)));
        let quota = &serde_json::to_value(view).unwrap()["quota"];
        assert_eq!(quota["targets"][0]["waiting_for_usage"], true);
        assert_eq!(quota["current"], true);
        clock.store(NOW_MS + 50, Ordering::Relaxed);
        let expired = controller.view();
        assert_eq!(expired.fresh_for, Some(Duration::from_millis(9951)));
        assert_eq!(expired.allowed_actions, [Action::Stop, Action::Restart]);
        let quota = &serde_json::to_value(expired).unwrap()["quota"];
        assert_eq!(quota["current"], false);
        assert!(quota["targets"][0]["waiting_for_usage"].is_null());
        read.finish(None);
        assert!(controller.view().allowed_actions.is_empty());
    }

    #[test]
    fn failed_action_refresh() {
        let (_temporary, controller, _) = test_controller();
        controller.set_visible(true);
        controller
            .begin_refresh()
            .unwrap()
            .finish(Some(snapshot("stopped", NOW_MS)));
        let old = controller.begin_refresh().unwrap();
        let action = controller.request_action(Action::Start).unwrap();
        controller.set_visible(false);
        assert!(!action.finish(Err(ProcessError::Exit(Some(7)))));
        assert!(old.finish(Some(snapshot("running", NOW_MS))));
        assert!(controller.view().allowed_actions.is_empty());
        controller
            .begin_refresh()
            .unwrap()
            .finish(Some(snapshot("stopped", NOW_MS)));
        let view = controller.view();
        assert_eq!(view.allowed_actions, [Action::Start]);
        assert_eq!(view.feedback.unwrap().kind, FeedbackKind::Error);
    }

    #[test]
    fn panel_is_private() {
        let (_temporary, controller, _) = test_controller();
        controller.set_visible(true);
        apply(
            &controller,
            json!({
                "schema_version":1,"observed_at_ms":NOW_MS,
                "service":{"state":"running","last_failure":{"code":"canary-header","details":"canary-path"}},
                "recent_routes":[
                    {"alias":"project-canary","provider":"canary-profile","model":"gpt-6-canary","reason":"canary-token"},
                    {"alias":"smart","provider":"meridian","model":"claude-opus-5-6","reason":"Retried after a rate limit","at_ms":NOW_MS}
                ],
                "quota":{"freshness":"fresh","observed_at_ms":NOW_MS,"targets":[
                    {"alias":"canary-tier","provider":"canary-provider","list":"main","position":1,"private_ordinal":2,"freshness":"fresh","observed_at_ms":NOW_MS,
                     "windows":[{"kind":"canary-account","freshness":"fresh","observed_at_ms":NOW_MS,"remaining_percent":20,"resets_at_ms":NOW_MS+20}]},
                    {"alias":"smart","provider":"meridian","list":"canary-list","position":2,"freshness":"canary-quota"}
                ]}
            }),
        );
        let view = serde_json::to_value(controller.view()).unwrap();
        assert!(!view.to_string().contains("canary"));
        assert_eq!(view["recent_routes"][0]["alias"], "Custom route");
        assert_eq!(view["recent_routes"][0]["model"], "Private model");
        assert_eq!(
            view["recent_routes"][1]["reason"],
            "Retried after a rate limit"
        );
        assert_eq!(view["recent_routes"][1]["at_ms"], NOW_MS);
        assert_eq!(view["last_failure"]["code"], "other");
        assert_eq!(view["quota"]["targets"][0]["private_ordinal"], 2);
        assert_eq!(view["quota"]["targets"][0]["windows"][0]["kind"], "unknown");
    }

    #[test]
    fn restart_invalidates_reads_at_dispatch_and_exit() {
        let (_temporary, controller, _clock) = test_controller();
        assert!(controller.begin_refresh().is_none());
        controller.set_visible(true);
        assert!(
            !controller
                .begin_refresh()
                .unwrap()
                .finish(Some(snapshot("running", NOW_MS)))
        );
        assert_eq!(
            controller.view().allowed_actions,
            [Action::Stop, Action::Restart]
        );

        let before_dispatch = controller.begin_refresh().unwrap();
        assert!(controller.begin_refresh().is_none());
        let action = controller.request_action(Action::Restart).unwrap();
        assert_eq!(controller.view().pending, Some(Action::Restart));
        assert!(matches!(
            controller.request_action(Action::Stop),
            Err(ActionError::Busy)
        ));
        assert!(controller.view().allowed_actions.is_empty());
        assert!(!before_dispatch.finish(Some(snapshot("stopped", NOW_MS))));
        assert_eq!(controller.view().status.service, ServiceState::Unavailable);

        let during_restart = controller.begin_refresh().unwrap();
        controller.set_visible(false);
        assert!(!action.run());
        assert_eq!(controller.view().pending, None);
        assert_eq!(
            controller.view().feedback.unwrap().kind,
            FeedbackKind::Success
        );
        assert!(controller.view().allowed_actions.is_empty());
        assert!(controller.begin_refresh().is_none());
        assert!(during_restart.finish(Some(snapshot("running", NOW_MS))));
        assert!(controller.view().allowed_actions.is_empty());

        let after_exit = controller.begin_refresh().unwrap();
        assert!(!after_exit.finish(Some(snapshot("stopped", NOW_MS))));
        assert_eq!(controller.view().allowed_actions, [Action::Start]);
        assert_eq!(
            controller.view().feedback.unwrap().message,
            "Restart command accepted."
        );
        assert!(controller.begin_refresh().is_none());
    }

    #[test]
    fn live_status_expires_while_a_read_is_pending() {
        let (_temporary, controller, clock) = test_controller();
        controller.set_visible(true);
        controller
            .begin_refresh()
            .unwrap()
            .finish(Some(snapshot("running", NOW_MS - 9_000)));
        let read = controller.begin_refresh().unwrap();
        let received = controller.view();
        assert_eq!(received.fresh_for, Some(Duration::from_millis(1_001)));
        assert!(received.status.quota.unwrap().current);
        assert_eq!(received.allowed_actions, [Action::Stop, Action::Restart]);

        clock.store(NOW_MS + 1_001, Ordering::Relaxed);
        let expired = controller.view();
        assert_eq!(expired.fresh_for, None);
        assert_eq!(expired.status.freshness, Freshness::Stale);
        assert!(!expired.status.quota.unwrap().current);
        assert!(expired.allowed_actions.is_empty());
        read.finish(None);
    }

    #[test]
    fn action_eligibility_checks_the_clock_and_latest_read_at_invocation() {
        let (_temporary, controller, clock) = test_controller();
        controller.set_visible(true);
        controller
            .begin_refresh()
            .unwrap()
            .finish(Some(snapshot("running", NOW_MS)));
        assert_eq!(
            controller.view().allowed_actions,
            [Action::Stop, Action::Restart]
        );
        assert!(matches!(
            controller.request_action(Action::Start),
            Err(ActionError::Unconfirmed)
        ));

        clock.store(NOW_MS + 10_001, Ordering::Relaxed);
        assert!(matches!(
            controller.request_action(Action::Restart),
            Err(ActionError::Unconfirmed)
        ));
        clock.store(NOW_MS, Ordering::Relaxed);
        for snapshot in [
            Some(snapshot("running", NOW_MS + 1)),
            Some(snapshot("unknown", NOW_MS)),
            None,
        ] {
            controller.begin_refresh().unwrap().finish(snapshot);
            assert!(matches!(
                controller.request_action(Action::Restart),
                Err(ActionError::Unconfirmed)
            ));
        }
        assert!(controller.view().status.last_known);
    }

    #[tokio::test]
    async fn fixtures_disable_mutations_even_with_fresh_running_status() {
        let preview = Preview::Running;
        let controller = Controller::new(Source::Preview(preview), move || preview.now_ms());
        controller.set_visible(true);
        controller.begin_refresh().unwrap().run().await;
        assert_eq!(controller.view().status.service, ServiceState::Running);
        assert!(controller.view().allowed_actions.is_empty());
        assert!(matches!(
            controller.request_action(Action::Restart),
            Err(ActionError::Disabled)
        ));
    }

    #[tokio::test]
    #[ignore = "requires an explicit absolute RPROXY_TEST_BIN"]
    async fn controller_candidate_cycle() {
        use std::{path::PathBuf, process::Command, time::Instant};

        let binary =
            PathBuf::from(env::var_os("RPROXY_TEST_BIN").expect("missing RPROXY_TEST_BIN"));
        assert!(binary.is_absolute(), "expected an absolute candidate path");
        let cli = Cli::resolve_with_fallbacks(Some(binary.parent().unwrap().as_os_str()), &[])
            .expect("missing executable candidate");
        assert_eq!(cli.executable(), binary);

        let Some(home) = env::var_os("RPROXY_MENU_FIXTURE").map(PathBuf::from) else {
            // The helper uses the shared synthetic Meridian server and launches
            // this same test executable under a fresh, fixture-only profile.
            let temp = tempfile::tempdir().unwrap();
            let python = env::split_paths(&env::var_os("PATH").unwrap())
                .map(|dir| dir.join("python3"))
                .find(|path| path.is_absolute() && path.is_file())
                .expect("python3 fixture runner");
            let result = Command::new(python)
                .args(["-IB", "tests/candidate.py"])
                .arg(binary)
                .arg(env::current_exe().unwrap())
                .env_clear()
                .env("HOME", temp.path())
                .env("TMPDIR", temp.path())
                .env("PATH", temp.path())
                .status()
                .unwrap();
            assert!(result.success());
            return;
        };
        for var in ["HOME", "XDG_CONFIG_HOME", "PATH", "TMPDIR"] {
            assert_eq!(env::var_os(var).as_deref(), Some(home.as_os_str()));
        }

        let controller = Controller::new(Source::Cli(cli), unix_ms);
        let mut slowest = Duration::ZERO;
        let mut read = async |expected| {
            let start = Instant::now();
            assert!(!controller.begin_refresh().unwrap().run().await);
            let view = controller.view();
            let data = serde_json::to_string(&view).unwrap();
            for marker in [
                "canary-",
                "fixture-",
                "ada@example.test",
                "grace",
                home.to_str().unwrap(),
            ] {
                assert!(!data.contains(marker));
            }
            slowest = slowest.max(start.elapsed());
            assert!(slowest < Duration::from_secs(3), "status took {slowest:?}");
            assert_eq!(view.status.service, expected);
            match expected {
                ServiceState::Stopped => assert_eq!(view.allowed_actions, [Action::Start]),
                ServiceState::Running => {
                    assert_eq!(view.allowed_actions, [Action::Stop, Action::Restart])
                }
                _ => unreachable!(),
            }
            view
        };
        controller.set_visible(true);
        read(ServiceState::Stopped).await;
        for (action, expected) in [
            (Action::Start, ServiceState::Running),
            (Action::Restart, ServiceState::Running),
            (Action::Stop, ServiceState::Stopped),
        ] {
            controller.set_visible(false);
            assert!(controller.request_action(action).unwrap().run());
            assert!(controller.view().allowed_actions.is_empty());
            let view = read(expected).await;
            assert_eq!(view.feedback.unwrap().kind, FeedbackKind::Success);
            assert!(controller.begin_refresh().is_none());
            controller.set_visible(true);
            if action == Action::Start {
                fs::write(home.join("started"), []).unwrap();
                let deadline = Instant::now() + Duration::from_secs(15);
                loop {
                    assert!(Instant::now() < deadline, "missing route or quota");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    if !home.join("sent").exists() {
                        continue;
                    }
                    let status = read(expected).await.status;
                    let Some(dashboard) = status.dashboard else {
                        continue;
                    };
                    let Some(quota) = status.quota.filter(|q| {
                        q.current && q.freshness == crate::status::QuotaFreshness::Fresh
                    }) else {
                        continue;
                    };
                    let route = &status.recent_routes[0];
                    assert_eq!(route.alias, "smart");
                    assert_eq!(route.provider, "meridian");
                    assert_eq!(route.model, "claude-opus-5-6");
                    assert_eq!(route.reason, "Pinned target");
                    assert_eq!(dashboard.providers[0].provider, "meridian");
                    assert!(
                        dashboard.providers[0].connections[0]
                            .windows
                            .iter()
                            .any(|w| {
                                w.kind == "five_hour" && w.remaining_percent == Some(75.0)
                            })
                    );
                    assert_eq!(dashboard.profiles[0].name, "default");
                    let forecast = &dashboard.profiles[0].routes[0];
                    assert_eq!(forecast.tier, "smart");
                    assert_eq!(forecast.mode, "pinned");
                    assert_eq!(forecast.next.as_ref().unwrap().model, route.model);
                    assert!(
                        quota.targets[0]
                            .windows
                            .iter()
                            .any(|w| w.kind == "five_hour" && w.remaining_percent == Some(75.0))
                    );
                    break;
                }
            } else {
                assert!(view.status.recent_routes.is_empty());
            }
        }
        for _ in 0..3 {
            read(ServiceState::Stopped).await;
        }
        eprintln!("Slowest controller status read through serialization: {slowest:?}");
    }
}
