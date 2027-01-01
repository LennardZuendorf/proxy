use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    time::Duration,
};

use block2::RcBlock;
use objc2::{
    AllocAnyThread, MainThreadMarker, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, ProtocolObject},
    sel,
};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSApplicationDidChangeScreenParametersNotification, NSEvent,
    NSEventMask, NSEventModifierFlags, NSImage, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength, NSWindowDidResignKeyNotification,
};
use objc2_foundation::{
    NSData, NSNotificationCenter, NSObjectProtocol, NSOperationQueue, NSSize, NSString,
};
use rproxy_menu_bar::{
    cli::Action,
    controller::Controller,
    display::{Display, PanelUpdate, UpdateKind},
};
use tauri::{
    ActivationPolicy, AppHandle, Manager, WindowEvent,
    async_runtime::{self, JoinHandle},
    ipc::Channel,
};

use crate::panel::{LABEL, Panel, status_item_contains};

const POLL_INTERVAL: Duration = Duration::from_secs(5);

thread_local! {
    static STATUS: RefCell<Option<NativeStatus>> = const { RefCell::new(None) };
    // This counts native input events only. Status reads and action ordering
    // are owned by Controller.
    static INPUT_GENERATION: Cell<u64> = const { Cell::new(0) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "RproxyStatusAction"]
    struct StatusAction;

    impl StatusAction {
        #[unsafe(method(toggle:))]
        fn toggle(&self, _sender: &AnyObject) {
            INPUT_GENERATION.with(|generation| generation.set(generation.get().wrapping_add(1)));
            if let Err(error) = with_status(NativeStatus::toggle) {
                eprintln!("rproxy panel could not toggle: {error}");
            }
        }
    }

    unsafe impl NSObjectProtocol for StatusAction {}
);

struct Observer {
    center: Retained<NSNotificationCenter>,
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Drop for Observer {
    fn drop(&mut self) {
        unsafe { self.center.removeObserver((*self.token).as_ref()) }
    }
}

struct KeyMonitor(Retained<AnyObject>);

impl Drop for KeyMonitor {
    fn drop(&mut self) {
        unsafe { NSEvent::removeMonitor(&self.0) }
    }
}

struct NativeStatus {
    app: AppHandle,
    bar: Retained<NSStatusBar>,
    item: Retained<NSStatusItem>,
    panel: Panel,
    controller: Controller,
    subscriber: RefCell<Option<Channel<PanelUpdate>>>,
    display: RefCell<Display>,
    poll: RefCell<Option<JoinHandle<()>>>,
    expiry: RefCell<Option<JoinHandle<()>>>,
    // NSControl does not own its target.
    _target: Retained<StatusAction>,
    _screen_observer: Observer,
    _focus_observer: Observer,
    _escape_monitor: KeyMonitor,
}

impl Drop for NativeStatus {
    fn drop(&mut self) {
        self.stop_polling();
        self.bar.removeStatusItem(&self.item);
    }
}

impl NativeStatus {
    fn button(&self) -> tauri::Result<Retained<objc2_app_kit::NSStatusBarButton>> {
        MainThreadMarker::new()
            .and_then(|marker| self.item.button(marker))
            .ok_or(tauri::Error::WindowNotFound)
    }

    fn toggle(&self) -> Result<(), String> {
        (|| {
            if self.panel.window.is_visible()? {
                return self.dismiss();
            }
            let button = self.button()?;
            self.panel.open(&button)?;
            self.controller.set_visible(true);
            self.publish(UpdateKind::Opened);
            refresh(self.app.clone(), &self.controller);
            let app = self.app.clone();
            let controller = self.controller.clone();
            let poll = async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(POLL_INTERVAL).await;
                    refresh(app.clone(), &controller);
                }
            });
            self.poll.replace(Some(poll));
            Ok(())
        })()
        .map_err(|error: tauri::Error| error.to_string())
    }

    fn dismiss(&self) -> tauri::Result<()> {
        self.panel.window.hide()?;
        self.stop_polling();
        Ok(())
    }

    fn stop_polling(&self) {
        self.controller.set_visible(false);
        if let Some(poll) = self.poll.take() {
            poll.abort();
        }
        self.schedule_expiry(None);
    }

    fn publish(&self, kind: UpdateKind) {
        let mut subscriber = self.subscriber.borrow_mut();
        if let Some(channel) = subscriber.as_ref() {
            let view = self.controller.view();
            let fresh_for = view.fresh_for;
            if channel
                .send(self.display.borrow_mut().update(kind, view))
                .is_ok()
            {
                self.schedule_expiry(fresh_for);
            } else {
                *subscriber = None;
                self.schedule_expiry(None);
            }
        }
    }

    fn schedule_expiry(&self, fresh_for: Option<Duration>) {
        if let Some(expiry) = self.expiry.take() {
            expiry.abort();
        }
        if let Some(delay) = fresh_for.filter(|_| self.panel.window.is_visible().unwrap_or(false)) {
            let app = self.app.clone();
            self.expiry.replace(Some(async_runtime::spawn(async move {
                tokio::time::sleep(delay).await;
                work_completed(app, false);
            })));
        }
    }
}

fn with_status<T>(action: impl FnOnce(&NativeStatus) -> Result<T, String>) -> Result<T, String> {
    STATUS.with(|slot| {
        let status = slot.borrow();
        action(status.as_ref().ok_or("status panel unavailable")?)
    })
}

fn dismiss_panel() -> Result<(), String> {
    with_status(|status| status.dismiss().map_err(|error| error.to_string()))
}

fn dismiss_from_keyboard() -> Result<(), String> {
    with_status(|status| {
        let focused = status
            .panel
            .window
            .is_focused()
            .map_err(|error| error.to_string())?;
        status.dismiss().map_err(|error| error.to_string())?;
        if focused
            && let Some(marker) = MainThreadMarker::new()
            && NSApplication::sharedApplication(marker).isActive()
            && let Ok(button) = status.button()
        {
            button.setAccessibilityFocused(true);
        }
        Ok(())
    })
}

fn defer(action: impl Fn() + 'static) {
    // AppKit notifications may be synchronous during show, hide and focus.
    // Run after the current event and after any outstanding STATUS borrow.
    let callback = RcBlock::new(action);
    unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&callback) };
}

fn defer_focus_loss() {
    let generation = INPUT_GENERATION.with(Cell::get);
    let normal_click = NSEvent::pressedMouseButtons() & 1 != 0
        && !NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Command);
    let click_location = normal_click.then(NSEvent::mouseLocation);
    defer(move || {
        if INPUT_GENERATION.with(Cell::get) == generation {
            let _ = with_status(|status| {
                // The menu bar can take focus before delivering its button action.
                let status_click = click_location.is_some_and(|point| {
                    status
                        .button()
                        .is_ok_and(|button| status_item_contains(&button, point))
                });
                if !status_click && !status.panel.window.is_focused().unwrap_or(false) {
                    status.dismiss().map_err(|error| error.to_string())?;
                }
                Ok(())
            });
        }
    });
}

fn install_status(
    app: &AppHandle,
    controller: Controller,
) -> Result<(), Box<dyn std::error::Error>> {
    let marker = MainThreadMarker::new().ok_or("not on the AppKit main thread")?;
    let panel = Panel::new(app)?;
    let native = panel.native()?;
    let image = NSImage::initWithData(
        NSImage::alloc(),
        &NSData::with_bytes(include_bytes!("../icons/glyph.png")),
    )
    .ok_or("invalid rproxy status image")?;
    image.setSize(NSSize::new(22.0, 22.0));
    image.setTemplate(true);

    let center = NSNotificationCenter::defaultCenter();
    let screen_callback = RcBlock::new(|_| {
        defer(|| {
            let _ = with_status(|status| {
                if status.panel.window.is_visible().unwrap_or(false)
                    && status
                        .button()
                        .and_then(|button| status.panel.refit(&button))
                        .is_err()
                {
                    status.dismiss().map_err(|error| error.to_string())?;
                }
                Ok(())
            });
        });
    });
    let screen_observer = Observer {
        token: unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidChangeScreenParametersNotification),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &screen_callback,
            )
        },
        center: center.clone(),
    };
    let focus_callback = RcBlock::new(|_| defer_focus_loss());
    let focus_observer = Observer {
        token: unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidResignKeyNotification),
                Some(native.as_ref()),
                None,
                &focus_callback,
            )
        },
        center,
    };
    let native_id = (native as *const _) as usize;
    let escape_callback = RcBlock::new(move |event: NonNull<NSEvent>| {
        // AppKit retains the event during the monitor callback.
        let key = unsafe { event.as_ref() };
        let in_panel = MainThreadMarker::new()
            .and_then(|marker| key.window(marker))
            .is_some_and(|window| Retained::as_ptr(&window) as usize == native_id);
        if in_panel && key.keyCode() == 53 {
            if !key.isARepeat() {
                let generation = INPUT_GENERATION.with(Cell::get);
                defer(move || {
                    if INPUT_GENERATION.with(Cell::get) == generation {
                        let _ = dismiss_from_keyboard();
                    }
                });
            }
            std::ptr::null_mut()
        } else {
            event.as_ptr()
        }
    });
    let escape_monitor = KeyMonitor(
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown,
                &escape_callback,
            )
        }
        .ok_or("could not monitor Escape for rproxy status")?,
    );
    panel.window.on_window_event(|event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            defer(|| {
                let _ = dismiss_panel();
            });
        }
    });

    let bar = NSStatusBar::systemStatusBar();
    let item = bar.statusItemWithLength(NSVariableStatusItemLength);
    let Some(button) = item.button(marker) else {
        bar.removeStatusItem(&item);
        return Err("rproxy status button unavailable".into());
    };
    button.setAccessibilityLabel(Some(&NSString::from_str("rproxy")));
    button.setImage(Some(&image));
    let target: Retained<StatusAction> = unsafe { msg_send![StatusAction::alloc(), init] };
    unsafe {
        button.setTarget(Some(&target));
        button.setAction(Some(sel!(toggle:)));
    }
    button.sendActionOn(NSEventMask::LeftMouseDown);

    STATUS.with(|slot| {
        *slot.borrow_mut() = Some(NativeStatus {
            app: app.clone(),
            bar,
            item,
            panel,
            controller,
            subscriber: RefCell::new(None),
            display: RefCell::new(Display::default()),
            poll: RefCell::new(None),
            expiry: RefCell::new(None),
            _target: target,
            _screen_observer: screen_observer,
            _focus_observer: focus_observer,
            _escape_monitor: escape_monitor,
        });
    });
    Ok(())
}

fn refresh(app: AppHandle, controller: &Controller) {
    if let Some(job) = controller.begin_refresh() {
        async_runtime::spawn(async move {
            work_completed(app, job.run().await);
        });
    }
}

fn work_completed(app: AppHandle, refresh_needed: bool) {
    let refresh_app = app.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = with_status(|status| {
            status.publish(UpdateKind::Status);
            if refresh_needed {
                refresh(refresh_app, &status.controller);
            }
            Ok(())
        });
    });
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let controller = Controller::from_env()?;
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            subscribe_status,
            dismiss_status,
            fit_status,
            request_action,
            quit_menu_bar
        ])
        .setup(move |app| {
            app.set_activation_policy(ActivationPolicy::Accessory);
            install_status(app.handle(), controller)
        })
        .build(tauri::generate_context!())?
        .run(|_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                STATUS.with(|slot| drop(slot.take()));
            }
        });
    Ok(())
}

async fn on_main<T: Send + 'static>(
    webview: &tauri::Webview,
    action: impl FnOnce(AppHandle) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    if webview.label() != LABEL {
        return Err("invalid webview".into());
    }
    let app = webview.app_handle().clone();
    let action_app = app.clone();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = sender.send(action(action_app));
    })
    .map_err(|error| error.to_string())?;
    receiver.await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn subscribe_status(
    webview: tauri::Webview,
    channel: Channel<PanelUpdate>,
) -> Result<(), String> {
    on_main(&webview, |_| {
        with_status(|status| {
            let view = status.controller.view();
            let fresh_for = view.fresh_for;
            let kind = if status
                .panel
                .window
                .is_visible()
                .map_err(|error| error.to_string())?
            {
                UpdateKind::Opened
            } else {
                UpdateKind::Status
            };
            channel
                .send(status.display.borrow_mut().update(kind, view))
                .map_err(|error| error.to_string())?;
            status.subscriber.replace(Some(channel));
            status.schedule_expiry(fresh_for);
            Ok(())
        })
    })
    .await
}

#[tauri::command]
async fn dismiss_status(webview: tauri::Webview) -> Result<(), String> {
    on_main(&webview, |_| dismiss_from_keyboard()).await
}

#[tauri::command]
async fn fit_status(
    webview: tauri::Webview,
    revision: String,
    measurement: u32,
    content_height: f64,
) -> Result<bool, String> {
    on_main(&webview, move |_| {
        with_status(|status| {
            if !status
                .panel
                .window
                .is_visible()
                .map_err(|error| error.to_string())?
                || !status.display.borrow_mut().accept_measurement(
                    &revision,
                    measurement,
                    content_height,
                )
            {
                return Ok(false);
            }
            status
                .button()
                .and_then(|button| status.panel.fit(&button, content_height))
                .map_err(|error| error.to_string())?;
            Ok(true)
        })
    })
    .await
}

#[tauri::command]
async fn request_action(webview: tauri::Webview, action: Action) -> Result<(), String> {
    on_main(&webview, move |app| {
        with_status(|status| {
            let job = status
                .controller
                .request_action(action)
                .map_err(|error| error.to_string())?;
            status.publish(UpdateKind::Status);
            let worker = async_runtime::spawn_blocking(move || job.run());
            async_runtime::spawn(async move {
                if let Ok(refresh_needed) = worker.await {
                    work_completed(app, refresh_needed);
                }
            });
            Ok(())
        })
    })
    .await
}

#[tauri::command]
async fn quit_menu_bar(webview: tauri::Webview) -> Result<(), String> {
    on_main(&webview, |app| {
        app.exit(0);
        Ok(())
    })
    .await
}
