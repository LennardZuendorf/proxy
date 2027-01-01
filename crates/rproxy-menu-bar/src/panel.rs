use std::cell::Cell;

use objc2_app_kit::{NSColor, NSStatusBarButton, NSWindow};
use objc2_foundation::{NSPoint, NSPointInRect, NSRect, NSSize};
use tauri::{WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "rproxy-status";
const WIDTH: f64 = 416.0;
const INITIAL_HEIGHT: f64 = 420.0;

// AppKit uses bottom-left coordinates in points, with possible negative
// origins for screens arranged left of or below the primary display.
fn panel_frame(anchor: NSRect, visible: NSRect, content_height: f64) -> NSRect {
    let width = WIDTH.min(visible.size.width);
    let top = anchor
        .origin
        .y
        .clamp(visible.origin.y, visible.origin.y + visible.size.height);
    let height = content_height.min(top - visible.origin.y);
    let x = (anchor.origin.x + anchor.size.width / 2.0 - width / 2.0).clamp(
        visible.origin.x,
        visible.origin.x + visible.size.width - width,
    );
    NSRect::new(NSPoint::new(x, top - height), NSSize::new(width, height))
}

fn screen_rect(button: &NSStatusBarButton, window: &NSWindow) -> NSRect {
    window.convertRectToScreen(button.convertRect_toView(button.bounds(), None))
}

pub fn status_item_contains(button: &NSStatusBarButton, point: NSPoint) -> bool {
    button
        .window()
        .is_some_and(|window| NSPointInRect(point, screen_rect(button, &window)))
}

pub struct Panel {
    pub window: WebviewWindow,
    content_height: Cell<f64>,
}

impl Panel {
    pub fn new(app: &tauri::AppHandle) -> tauri::Result<Self> {
        let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
            .on_navigation(|url| matches!(url.as_str(), "tauri://localhost" | "tauri://localhost/"))
            .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
            .title("rproxy status")
            .visible(false)
            .focused(false)
            .focusable(true)
            .decorations(false)
            .resizable(false)
            .shadow(true)
            .skip_taskbar(true)
            .inner_size(WIDTH, INITIAL_HEIGHT)
            .build()?;
        let panel = Self {
            window,
            content_height: Cell::new(INITIAL_HEIGHT),
        };
        let native = panel.native()?;
        native.setOpaque(false);
        native.setBackgroundColor(Some(&NSColor::clearColor()));
        let content = native.contentView().ok_or(tauri::Error::WindowNotFound)?;
        content.setWantsLayer(true);
        let layer = content.layer().ok_or(tauri::Error::WindowNotFound)?;
        layer.setCornerRadius(12.0);
        layer.setMasksToBounds(true);
        Ok(panel)
    }

    pub fn native(&self) -> tauri::Result<&NSWindow> {
        // Tauri owns the NSWindow for the lifetime of the WebView window.
        // Panel is used only through the main-thread status item.
        Ok(unsafe { &*self.window.ns_window()?.cast::<NSWindow>() })
    }

    pub fn open(&self, button: &NSStatusBarButton) -> tauri::Result<()> {
        self.refit(button)?;
        self.window.show()?;
        if let Err(error) = self.window.set_focus() {
            let _ = self.window.hide();
            return Err(error);
        }
        Ok(())
    }

    pub fn fit(&self, button: &NSStatusBarButton, content_height: f64) -> tauri::Result<()> {
        if content_height == self.content_height.get() {
            return Ok(());
        }
        self.set_frame(button, content_height)?;
        self.content_height.set(content_height);
        Ok(())
    }

    pub fn refit(&self, button: &NSStatusBarButton) -> tauri::Result<()> {
        self.set_frame(button, self.content_height.get())
    }

    fn set_frame(&self, button: &NSStatusBarButton, content_height: f64) -> tauri::Result<()> {
        let button_window = button.window().ok_or(tauri::Error::WindowNotFound)?;
        let screen = button_window.screen().ok_or(tauri::Error::WindowNotFound)?;
        let anchor = screen_rect(button, &button_window);
        let frame = panel_frame(anchor, screen.visibleFrame(), content_height);
        if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
            return Err(tauri::Error::WindowNotFound);
        }
        let window = self.native()?;
        window.setFrame_display(frame, true);
        window.setFrameOrigin(frame.origin);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    #[test]
    fn centers_under_status_item_on_negative_screen() {
        let visible = rect(-1440.0, -900.0, 1440.0, 875.0);
        let anchor = rect(-650.0, -25.0, 24.0, 25.0);
        let panel = panel_frame(anchor, visible, INITIAL_HEIGHT);
        assert_eq!(panel.origin.x + panel.size.width / 2.0, -638.0);
        assert_eq!(panel.origin.y + panel.size.height, -25.0);
    }

    #[test]
    fn clamps_at_both_horizontal_edges() {
        let visible = rect(-1440.0, 0.0, 1440.0, 875.0);
        let left = panel_frame(rect(-1440.0, 875.0, 24.0, 25.0), visible, INITIAL_HEIGHT);
        let right = panel_frame(rect(-24.0, 875.0, 24.0, 25.0), visible, INITIAL_HEIGHT);
        assert_eq!(left.origin.x, -1440.0);
        assert_eq!(right.origin.x + right.size.width, 0.0);
    }

    #[test]
    fn fits_short_expanded_and_oversized_content_at_the_same_anchor() {
        let visible = rect(-600.0, 0.0, 600.0, 675.0);
        let anchor = rect(-300.0, 670.0, 22.0, 25.0);
        for (requested, fitted) in [(160.0, 160.0), (525.0, 525.0), (6_000.0, 670.0)] {
            let frame = panel_frame(anchor, visible, requested);
            assert_eq!(frame.size.height, fitted);
            assert_eq!(frame.origin.y + frame.size.height, 670.0);
        }
    }

    #[test]
    fn fits_a_short_narrow_visible_frame() {
        let visible = rect(-500.0, 100.0, 220.0, 120.0);
        let anchor = rect(-300.0, 230.0, 20.0, 25.0);
        assert_eq!(panel_frame(anchor, visible, INITIAL_HEIGHT), visible);
    }
}
