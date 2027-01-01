use serde::Serialize;

use crate::controller::PanelView;

const MAX_CONTENT_HEIGHT: f64 = 65_536.0;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateKind {
    Opened,
    Status,
}

#[derive(Serialize)]
pub struct PanelUpdate {
    #[serde(rename = "type")]
    kind: UpdateKind,
    revision: String,
    model: PanelView,
}

#[derive(Default)]
pub struct Display {
    revision: u64,
    last_measurement: u32,
}

impl Display {
    pub fn update(&mut self, kind: UpdateKind, model: PanelView) -> PanelUpdate {
        self.revision += 1;
        self.last_measurement = 0;
        PanelUpdate {
            kind,
            revision: self.revision.to_string(),
            model,
        }
    }

    pub fn accept_measurement(&mut self, revision: &str, measurement: u32, height: f64) -> bool {
        if revision.parse() != Ok(self.revision)
            || measurement <= self.last_measurement
            || !(0.0 < height && height <= MAX_CONTENT_HEIGHT)
        {
            return false;
        }
        self.last_measurement = measurement;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_panel_measurements_are_positive_bounded_and_ordered() {
        let mut display = Display::default();
        let revision = display.update(UpdateKind::Opened, panel_view()).revision;
        assert!(!display.accept_measurement(&revision, 0, 100.0));
        for invalid in [0.0, -10.0, f64::NAN, f64::INFINITY, 100_000.0] {
            assert!(!display.accept_measurement(&revision, 1, invalid));
        }
        assert!(display.accept_measurement(&revision, 1, 180.0));
        assert!(!display.accept_measurement(&revision, 1, 240.0));
        assert!(display.accept_measurement(&revision, 3, 240.0));
        assert!(!display.accept_measurement(&revision, 2, 180.0));
    }

    #[test]
    fn a_refresh_or_reopen_invalidates_previous_measurements() {
        let mut display = Display::default();
        let opened = display.update(UpdateKind::Opened, panel_view());
        assert!(display.accept_measurement(&opened.revision, 1, 180.0));
        let refreshed = display.update(UpdateKind::Status, panel_view());
        assert!(!display.accept_measurement(&opened.revision, 2, 250.0));
        assert!(display.accept_measurement(&refreshed.revision, 1, 250.0));
        let reopened = display.update(UpdateKind::Opened, panel_view());
        assert!(!display.accept_measurement(&refreshed.revision, 2, 180.0));
        assert!(display.accept_measurement(&reopened.revision, 1, 180.0));
    }

    #[test]
    fn open_and_refresh_events_identify_the_model_and_revision() {
        let mut display = Display::default();
        let opened = display.update(UpdateKind::Opened, panel_view());
        let refreshed = display.update(UpdateKind::Status, panel_view());
        let opened = serde_json::to_value(opened).unwrap();
        let refreshed = serde_json::to_value(refreshed).unwrap();
        assert_eq!(opened["type"], "opened");
        assert_eq!(refreshed["type"], "status");
        assert_eq!(opened["revision"], "1");
        assert_eq!(refreshed["revision"], "2");
        assert_eq!(opened["model"]["service"], "unavailable");
    }

    fn panel_view() -> PanelView {
        PanelView {
            status: Default::default(),
            allowed_actions: &[],
            pending: None,
            fresh_for: None,
            feedback: None,
        }
    }
}
