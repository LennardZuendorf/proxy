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
        let status = state.status.view((self.clock)());
        let allowed_actions = self.allowed_actions(&state, &status);
        let fresh_for = status
            .age_ms
            .filter(|&age| age <= MAX_OBSERVATION_AGE_MS && matches!(self.source, Source::Cli(_)))
            .map(|age| Duration::from_millis(MAX_OBSERVATION_AGE_MS + 1 - age));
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
            ServiceState::Running => &[Action::Stop, Action::Restart],
            ServiceState::Unavailable | ServiceState::Unknown => &[],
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
        Ok(()) => (FeedbackKind::Success, format!("{name} completed.")),
        Err(error) => {
            let detail = match error {
                ProcessError::Launch => "could not launch rproxy".into(),
                ProcessError::Wait => "could not wait for rproxy".into(),
                ProcessError::Exit(Some(code)) => format!("rproxy exited with code {code}"),
                ProcessError::Exit(None) => "rproxy exited without a status code".into(),
            };
            (FeedbackKind::Error, format!("{name} failed. {detail}."))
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
}
