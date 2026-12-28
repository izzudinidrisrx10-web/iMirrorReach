//! Control orchestration; Raw Input publishes into a coalescing mailbox, never this command queue.
use crate::{
    low_latency::{Signal, Waiter},
    raw_input::RawInput,
};
use crossbeam_channel::{Receiver, Sender, bounded};
use imirror_coordinate_map::Size;
use imirror_input_ble::{BluetoothError, Diagnostics, HidPeripheral, mouse_report};
use imirror_input_core::{
    Controller, Input,
    metrics::{Metrics, now_ns},
    relative::{DRAG_REPORTS, GuiAction, Mailbox, Packet},
};
use imirror_input_wda::Wda;
use imirror_input_wda::runtime::ManagedRuntime;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::Win32::Foundation::{HWND, RECT};

pub enum Command {
    WdaConnect,
    RefreshGeometry,
    BleStart,
    PointerSpeed(u16),
    Disable,
    Action(Input),
}
struct QueuedCommand {
    command: Command,
    queued_ns: u64,
    origin: Option<crate::wda_input_trace::Origin>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Off,
    BluetoothMouse,
    Wda,
}
#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    pub home: bool,
    pub keyboard: bool,
    pub mouse: bool,
}
#[derive(Clone, Default)]
pub struct Snapshot {
    pub geometry: Option<Size>,
    pub message: String,
    pub ble: Diagnostics,
    pub ble_error: Option<String>,
    pub last_gui_action: Option<String>,
    pub mode: u8,
    pub pointer_speed_percent: u16,
    pub pointer_settings_notice: Option<String>,
    pub performance: imirror_input_core::metrics::Snapshot,
    pub connection_interval_us: Option<u64>,
    pub pacing_interval_us: u64,
    pub high_resolution_wait: bool,
    pub captured: bool,
    pub emergency_shortcut_available: bool,
    pub ready: bool,
    pub transition_queue_depth: usize,
    pub diagnostics_error: Option<String>,
    pub wda_metrics: Option<serde_json::Value>,
    pub wda_runtime: Option<serde_json::Value>,
    pub wda_last_failure: Option<serde_json::Value>,
}
pub struct ControlManager {
    commands: Sender<QueuedCommand>,
    pub snapshots: Receiver<Snapshot>,
    pub mailbox: Arc<Mailbox>,
    raw: Option<RawInput>,
    raw_error: Option<String>,
    backend: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    log_thread: Option<JoinHandle<()>>,
    pub diagnostics: Arc<crate::diagnostics::Store>,
}
impl ControlManager {
    pub fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let signal = Signal::new()?;
        let wake_signal = signal.clone();
        let metrics = Arc::new(Metrics::default());
        let mailbox = Arc::new(Mailbox::new(metrics, Arc::new(move || wake_signal.pulse())));
        let (raw, raw_error) = match RawInput::start(mailbox.clone()) {
            Ok(raw) => (Some(raw), None),
            Err(error) => (None, Some(error)),
        };
        let hotkey = raw.as_ref().is_some_and(RawInput::hotkey_ready);
        let invalidation = raw
            .as_ref()
            .map(RawInput::invalidation_handler)
            .unwrap_or_else(|| {
                let input = mailbox.clone();
                Arc::new(move || input.invalidate())
            });
        let (commands, incoming) = bounded::<QueuedCommand>(16);
        let (outgoing, snapshots) = bounded(1);
        let replace = snapshots.clone();
        let (log_tx, log_rx) = bounded::<Snapshot>(1);
        let (log_thread, diagnostics) = crate::diagnostics::start_writer(log_rx)?;
        let diagnostic_state = diagnostics.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let backend = Arc::new(AtomicU8::new(0));
        let selected_backend = backend.clone();
        let input = mailbox.clone();
        let initial_error = raw_error.clone();
        let thread=thread::Builder::new().name("imirror-control".into()).spawn(move||{
            let mut snapshot=Snapshot{emergency_shortcut_available:hotkey,..Snapshot::default()};
            if let Some(error)=&initial_error{snapshot.ble_error=Some(error.clone());snapshot.message=error.clone();}
            let (speed,writable)=match crate::pointer_settings::load(){Ok(speed)=>(speed,true),Err(error)=>{snapshot.pointer_settings_notice=Some(error.to_string());(100,false)}};
            input.sensitivity.store(speed,Ordering::Relaxed);snapshot.pointer_speed_percent=speed;
            let _mta=match imirror_platform_windows::Mta::new(){Ok(mta)=>mta,Err(error)=>{snapshot.message=error.to_string();let _=outgoing.send(snapshot);return;}};
            let waiter=match Waiter::new(signal.clone()){Ok(waiter)=>waiter,Err(error)=>{snapshot.message=error.to_string();let _=outgoing.send(snapshot);return;}};
            snapshot.high_resolution_wait=waiter.high_resolution;
            let mut ble:Option<HidPeripheral>=None;let mut wda:Option<Wda>=None;
            let mut requested_target = None;
            let mut managed:Option<ManagedRuntime>=None;let mut wda_epoch=0;let mut attach_at=Instant::now();
            let mut ble_wanted=false;let mut retry_at=Instant::now();let mut diagnostics_at=Instant::now();let mut publish_at=Instant::now();let mut save_at:Option<Instant>=None;
            let mut next_movement=0u64;let mut cadence_us=7_500u64;let mut completion_ema_us=0u64;
            while !stopping.load(Ordering::Acquire){
                if let Some(runtime)=&managed{
                    let state=runtime.status();
                    if !state.ready || state.generation!=wda_epoch{
                        input.ready.store(false,Ordering::Release);wda=None;snapshot.geometry=None;snapshot.mode=0;selected_backend.store(0,Ordering::Release);
                        snapshot.message=state.message;
                    }
                }
                while let Ok(queued)=incoming.try_recv(){
                    if stopping.load(Ordering::Acquire){break;}
                    let dequeued_ns=now_ns();
                    let command=queued.command;
                    let http_before=wda.as_ref().map_or(0,Wda::request_count);
                    let operation=match &command{Command::Action(Input::Tap(_))=>"tap",Command::Action(Input::Swipe{..})=>"swipe",Command::Action(Input::Text(_))=>"text",Command::Action(_)=>"button/release",Command::RefreshGeometry=>"geometry",_=>"setup"};
                    let action=matches!(&command,Command::Action(_));
                    if action{crate::wda_input_trace::record("dispatch",operation,None);}
                    let result=(||->Result<(),String>{match command{
                        Command::BleStart=>{
                            if let Some(error)=&initial_error{return Err(error.clone());}
                            drop(managed.take());
                            input.invalidate();input.enabled.store(true,Ordering::Release);wda=None;snapshot.geometry=None;ble_wanted=true;retry_at=Instant::now();snapshot.ble_error=None;snapshot.mode=1;selected_backend.store(1,Ordering::Release);
                        },
                        Command::WdaConnect=>{
                            input.enabled.store(false,Ordering::Release);input.invalidate();ble_wanted=false;ble=None;wda=None;snapshot.mode=0;snapshot.geometry=None;selected_backend.store(0,Ordering::Release);
                            input.reset_target_selection();
                            requested_target = None;
                            drop(managed.take());
                            if ManagedRuntime::configured(){
                                managed=Some(ManagedRuntime::start().map_err(|e|e.to_string())?);attach_at=Instant::now();snapshot.ble_error=None;snapshot.message="Starting advanced control. Keep the iPhone unlocked.".into();
                            }else{
                                let mut client=create_wda().map_err(|e|e.to_string())?;
                                snapshot.geometry=Some(client.geometry().map_err(|e|e.to_string())?);wda=Some(client);snapshot.mode=2;selected_backend.store(2,Ordering::Release);input.ready.store(true,Ordering::Release);snapshot.ble_error=None;snapshot.message="Advanced control connected".into();
                            }
                        },
                        Command::RefreshGeometry=>{if let Some(wda)=&mut wda{snapshot.geometry=Some(wda.geometry().map_err(|e|e.to_string())?);}},
                        Command::PointerSpeed(speed)=>{input.sensitivity.store(speed.clamp(5,200),Ordering::Relaxed);save_at=Some(Instant::now()+Duration::from_millis(400));},
                        Command::Disable=>{
                            input.release();input.ready.store(false,Ordering::Release);input.enabled.store(false,Ordering::Release);
                            input.reset_target_selection();
                            requested_target = None;
                            if let Some(ble)=&mut ble{ble.release();}
                            if let Some(wda)=&mut wda{let _=wda.dispatch(Input::Release);}
                            drop(managed.take());
                            ble=None;wda=None;ble_wanted=false;snapshot.mode=0;snapshot.ble=Diagnostics::default();snapshot.message="Control is off".into();selected_backend.store(0,Ordering::Release);
                        },
                        Command::Action(action)=>{if !input.ready.load(Ordering::Acquire){return Err("Advanced control is not ready. The queued action was not sent.".into());}wda.as_mut().ok_or("Advanced control is not connected")?.dispatch(action).map_err(|e|e.to_string())?;}
                    }Ok(())})();
                    if action {
                        crate::wda_input_trace::dispatch(crate::wda_input_trace::Dispatch {
                            origin:queued.origin,queued_ns:queued.queued_ns,dequeued_ns,completed_ns:now_ns(),
                            http:wda.as_ref().and_then(|w|w.last_timing).filter(|h|h.start_ns>=dequeued_ns),
                            http_requests:wda.as_ref().map_or(0,Wda::request_count).saturating_sub(http_before),
                            operation,success:result.is_ok(),
                        });
                    }
                    if let Err(error)=result{
                        if action || wda.is_some(){
                            crate::wda_input_trace::record("failed",operation,None);
                            snapshot.wda_last_failure=Some(serde_json::json!({"at_ns":now_ns(),"operation":operation,"error":error,"session_metrics":wda.as_ref().map(Wda::diagnostics)}));
                        }
                        if selected_backend.load(Ordering::Acquire)==2{input.ready.store(false,Ordering::Release);snapshot.geometry=None;if managed.is_some(){wda=None;}}snapshot.message=error.clone();snapshot.ble_error=Some(error);
                    }else if action{crate::wda_input_trace::record("completed",operation,None);}
                }
                if stopping.load(Ordering::Acquire){break;}
                if let Some(runtime)=&managed{
                    let state=runtime.status();
                    if state.ready && wda.is_none() && Instant::now()>=attach_at{
                        attach_at=Instant::now()+Duration::from_secs(2);
                        let result=(||->Result<(Wda,Size),String>{
                            let mut client=create_wda().map_err(|e|e.to_string())?;
                            let size=client.geometry().map_err(|e|e.to_string())?;
                            let current=runtime.status();if !current.ready || current.generation!=state.generation{return Err("WDA restarted while connecting. Retrying.".into());}
                            Ok((client,size))
                        })();
                        match result{Ok((client,size))=>{crate::wda_input_trace::record("session_ready","New WDA session; click counters retained",None);wda=Some(client);wda_epoch=state.generation;snapshot.geometry=Some(size);snapshot.mode=2;selected_backend.store(2,Ordering::Release);input.ready.store(true,Ordering::Release);snapshot.ble_error=None;snapshot.message="Advanced control connected".into();},Err(error)=>{snapshot.ble_error=Some(error.clone());snapshot.message=error;}}
                    }
                    snapshot.wda_runtime=Some(runtime.diagnostics());
                }else{snapshot.wda_runtime=None;}
                if ble_wanted && ble.is_none() && Instant::now()>=retry_at{
                    match HidPeripheral::start(&mut snapshot.ble) {
                        Ok(mut service) => {
                            let wake = signal.clone();
                            service.set_waker(Arc::new(move || wake.pulse()));
                            input.set_cancellation_handler(service.cancellation_handler());
                            service.set_invalidation_handler(invalidation.clone());
                            ble = Some(service);
                            diagnostics_at = Instant::now();
                            snapshot.ble_error = None;
                        }
                        Err(error) => {
                            snapshot.ble_error = Some(error.to_string());
                            snapshot.message = error.to_string();
                            retry_at = Instant::now() + Duration::from_secs(3);
                        }
                    }
                }
                if let Some(service)=&mut ble{
                    if let Some(selection) = input.take_target_switch() {
                        service.release();
                        service.invalidate();
                        requested_target = Some(selection);
                        diagnostics_at = Instant::now();
                    }
                    if Instant::now()>=diagnostics_at{
                        diagnostics_at=Instant::now()+Duration::from_millis(500);
                        if let Err(error)=service.validate_subscriptions(){service.invalidate();snapshot.ble_error=Some(error.to_string());}
                        match service.diagnostics(){Ok(mut d)=>{
                            if !service.cached_ready() && d.advertising_status=="STARTED" && d.enumeration.protocol_mode==1 && !d.enumeration.suspended {
                                let target = match &requested_target {
                                    Some(selection) => d.mouse_subscribers.iter().find(|id| *id == &selection.id),
                                    None if d.mouse_subscribers.len() == 1 => d.mouse_subscribers.first(),
                                    None => None,
                                };
                                if let Some(id) = target {
                                    match service.select(id) {
                                        Ok(()) => {
                                            if let Some(selection) = &requested_target {
                                                input.target_selected(selection);
                                            }
                                            d.selected_target = Some(id.clone());
                                            snapshot.ble_error = None;
                                        }
                                        Err(error) => snapshot.ble_error = Some(error.to_string()),
                                    }
                                }
                            }
                            snapshot.message = if service.cached_ready() {
                                "Control ready. Click the video to capture; Ctrl+Alt+Q releases.".into()
                            } else if requested_target.is_some() {
                                "Waiting for the selected Bluetooth subscriber. Select a different target to switch.".into()
                            } else if d.advertising_status=="STARTED" {
                                "Pair this PC with your iPhone in Bluetooth settings, then enable AssistiveTouch.".into()
                            } else {
                                d.guidance().into()
                            };
                            snapshot.ble=d;
                        },Err(error)=>{snapshot.ble_error=Some(error.to_string());service.invalidate();}}
                    }
                    let ready = input.publish_ble_ready(service.cached_ready() && hotkey);
                    // An invalidation callback racing the publication must win.
                    if !service.cached_ready(){input.ready.store(false,Ordering::Release);}
                    snapshot.connection_interval_us=service.connection_interval_us();
                    // Negotiated interval is authoritative. Completion may mean Windows queueing.
                    // If the API is unavailable, use at least the BLE minimum plus observed completion,
                    // mark the fallback in diagnostics, and require a physical stability check.
                    cadence_us=snapshot.connection_interval_us.unwrap_or(completion_ema_us.saturating_mul(2).max(7_500));
                    if ready {
                        let now=now_ns();let stale_age=cadence_us.clamp(8_000,50_000)*1000;
                        if let Some(packet)=input.take(now,now>=next_movement,stale_age){
                            if let Packet::Gui(request) = packet {
                                if !input.gui_current(request) {
                                    continue;
                                }
                                if request.expired(now) {
                                    input.release_gui(Some(request));
                                    snapshot.last_gui_action =
                                        Some("Queue expired. GUI control released.".into());
                                    continue;
                                }
                                let acquire = || input.gui_submission(request);
                                let result = match request.action {
                                    GuiAction::Drag(dx, dy) => service.drag_cached(
                                        (i32::from(dx), i32::from(dy)),
                                        DRAG_REPORTS,
                                        acquire,
                                        || input.gui_continuation(request),
                                    ),
                                    GuiAction::Key(modifiers, usage) => {
                                        service.key_cached(modifiers, usage, acquire)
                                    }
                                    action => if let Some((dx, dy)) = action.delta() {
                                        service.mouse_guarded(mouse_report(0, dx, dy, 0), acquire, || {})
                                    } else {
                                        service.click_cached(acquire, || input.gui_current(request))
                                    },
                                };
                                // Nothing was sent, so the mouse connection stays usable.
                                if matches!(result, Err(BluetoothError::NoKeyboardSubscriber)) {
                                    input.release_gui(Some(request));
                                    snapshot.last_gui_action =
                                        Some("This iPhone has no Bluetooth keyboard connection. GUI control released.".into());
                                    continue;
                                }
                                if matches!(result, Ok(false)) {
                                    if request.expired(now_ns()) {
                                        input.release_gui(Some(request));
                                        snapshot.last_gui_action =
                                            Some("Queue expired. GUI control released.".into());
                                    }
                                    continue;
                                }
                                next_movement = now_ns() + cadence_us * 1000;
                                snapshot.last_gui_action = Some(match result {
                                    Ok(_) => {
                                        input.submitted(request);
                                        "Bluetooth report submitted. Check the iPhone.".into()
                                    }
                                    Err(error) => {
                                        input.metrics.failed.fetch_add(1, Ordering::Relaxed);
                                        snapshot.ble_error = Some(error.to_string());
                                        input.invalidate();
                                        service.release();
                                        service.invalidate();
                                        diagnostics_at = Instant::now();
                                        format!("GUI control released: {error}")
                                    }
                                });
                                continue;
                            }
                            if !input.captured.load(Ordering::Acquire) && !packet.is_neutral(){continue;}
                            let timing=packet.timing();if timing.received!=0{input.metrics.queue.record(now.saturating_sub(timing.queued));}
                            let started=now_ns();
                            let mouse = |report: [u8; 6], observe: &mut dyn FnMut()| {
                                service.mouse_guarded(
                                    report,
                                    || input.physical_submission(timing.capture_generation, report == [0; 6]),
                                    observe,
                                )
                            };
                            let result=match packet{
                                Packet::Button{previous,buttons,dx,dy,wheel,..}=>{
                                    let movement=if dx!=0||dy!=0 {mouse(mouse_report(previous,dx,dy,0),&mut ||input.metrics.submitted(timing.received,now_ns(),false,false))}else{Ok(false)};
                                    // Never suppress UP because a movement send failed ambiguously.
                                    let buttons=if input.captured.load(Ordering::Acquire){buttons}else{0};
                                    let transition=mouse(mouse_report(buttons,0,0,wheel),&mut ||{let at=now_ns();input.metrics.submitted(timing.button,at,true,false);if timing.wheel!=0{input.metrics.wheel.record(at.saturating_sub(timing.wheel));}});
                                    movement.and(transition)
                                },
                                Packet::Mouse{buttons,dx,dy,wheel,..}=>mouse(mouse_report(buttons,dx,dy,wheel),&mut ||{
                                    let at=now_ns();input.metrics.submitted(timing.received,at,false,false);
                                    if timing.button!=0{input.metrics.buttons.record(at.saturating_sub(timing.button));}
                                    if timing.wheel!=0{input.metrics.wheel.record(at.saturating_sub(timing.wheel));}
                                }),
                                Packet::Keyboard{modifiers,keys,..}=>service.keyboard_guarded(
                                    modifiers,
                                    &keys,
                                    || input.physical_submission(timing.capture_generation, modifiers == 0 && keys == [0; 6]),
                                    || {},
                                ),
                                Packet::Gui(_)=>unreachable!(),
                            };
                            if matches!(result, Ok(false)) {
                                continue;
                            }
                            let completed=now_ns();let elapsed=(completed-started)/1000;completion_ema_us=if completion_ema_us==0{elapsed}else{(completion_ema_us*7+elapsed)/8};
                            if matches!(packet,Packet::Mouse{..}|Packet::Button{..}){next_movement=completed+cadence_us*1000;}
                            match result{Ok(_)=>{if timing.received!=0 && matches!(packet,Packet::Mouse{..}|Packet::Button{..}){input.metrics.complete.record(completed.saturating_sub(timing.received));}},Err(error)=>{input.metrics.failed.fetch_add(1,Ordering::Relaxed);snapshot.ble_error=Some(error.to_string());service.invalidate();diagnostics_at=Instant::now();}}
                            continue;
                        }
                    }
                }
                if save_at.is_some_and(|at|Instant::now()>=at){save_at=None;if writable{snapshot.pointer_settings_notice=crate::pointer_settings::save(input.sensitivity.load(Ordering::Relaxed)).err().map(|e|e.to_string());}}
                if Instant::now()>=publish_at{
                    snapshot.wda_metrics=wda.as_ref().map(Wda::diagnostics);
                    publish_at=Instant::now()+Duration::from_secs(1);snapshot.performance=input.metrics.snapshot();snapshot.pointer_speed_percent=input.sensitivity.load(Ordering::Relaxed);snapshot.pacing_interval_us=cadence_us;snapshot.captured=input.captured.load(Ordering::Acquire);
                    snapshot.ready=input.ready.load(Ordering::Acquire);snapshot.transition_queue_depth=input.transition_depth();
                    snapshot.diagnostics_error=diagnostic_state.error.lock().unwrap_or_else(|e|e.into_inner()).clone();
                    if outgoing.is_full(){let _=replace.try_recv();}let _=outgoing.try_send(snapshot.clone());let _=log_tx.try_send(snapshot.clone());
                }
                let mut wait=publish_at.saturating_duration_since(Instant::now()).min(Duration::from_millis(100));
                // Only a BLE service can consume this mailbox. WDA must not wake
                // continuously for BLE neutral reports left by release().
                if ble.is_some()&&input.ready.load(Ordering::Acquire)&&input.has_pending(){wait=wait.min(Duration::from_nanos(next_movement.saturating_sub(now_ns()).max(1)));}
                if waiter.wait(wait).is_err(){input.release();break;}
            }
            input.release();input.ready.store(false,Ordering::Release);
            drop(ble.take()); // Drop sends neutral reports and stops advertising once.
            if let Some(wda)=&mut wda{let _=wda.dispatch(Input::Release);}
            drop(managed.take());
            if writable{let _=crate::pointer_settings::save(input.sensitivity.load(Ordering::Relaxed));}
        })?;
        Ok(Self {
            commands,
            snapshots,
            mailbox,
            raw,
            raw_error,
            backend,
            stop,
            thread: Some(thread),
            log_thread: Some(log_thread),
            diagnostics,
        })
    }
    fn enqueue(&self, command: Command) -> bool {
        let origin = if matches!(
            &command,
            Command::Action(Input::Tap(_) | Input::Swipe { .. })
        ) {
            crate::wda_input_trace::take_origin()
        } else {
            None
        };
        let sent = self
            .commands
            .try_send(QueuedCommand {
                command,
                origin,
                queued_ns: now_ns(),
            })
            .is_ok();
        self.mailbox.wake();
        sent
    }
    pub fn enable(&self) -> bool {
        if self.raw_error.is_some() {
            return false;
        }
        self.enqueue(Command::BleStart)
    }
    pub fn disable(&self) -> bool {
        self.mailbox.enabled.store(false, Ordering::Release);
        self.release();
        self.enqueue(Command::Disable)
    }
    pub fn is_ready(&self) -> bool {
        self.mailbox.ready.load(Ordering::Acquire)
    }
    pub fn backend(&self) -> Backend {
        match self.backend.load(Ordering::Acquire) {
            1 => Backend::BluetoothMouse,
            2 => Backend::Wda,
            _ => Backend::Off,
        }
    }
    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            home: self.backend() == Backend::Wda && self.is_ready(),
            mouse: self.raw.is_some(),
            keyboard: self.raw.is_some() || self.backend() == Backend::Wda,
        }
    }
    pub fn capture(&self, owner: HWND, bounds: RECT) {
        if let Some(raw) = &self.raw {
            raw.capture(owner, bounds);
        }
    }
    pub fn release_on_focus_loss(&self) {
        if let Some(raw) = &self.raw {
            raw.release_on_focus_loss();
        } else {
            self.mailbox.release_on_focus_loss();
        }
    }
    pub fn release(&self) {
        if let Some(raw) = &self.raw {
            raw.release();
        } else {
            self.mailbox.release();
        }
    }
    pub fn send(&self, command: Command) -> bool {
        match command {
            Command::BleStart => self.enable(),
            Command::Disable => self.disable(),
            command => self.enqueue(command),
        }
    }
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.mailbox.enabled.store(false, Ordering::Release);
        self.mailbox.ready.store(false, Ordering::Release);
        self.release();
        if let Some(raw) = &self.raw {
            raw.request_stop();
        }
        self.mailbox.wake();
    }
    pub fn is_stopped(&self) -> bool {
        self.raw.as_ref().is_none_or(RawInput::is_stopped)
            && self.thread.as_ref().is_none_or(JoinHandle::is_finished)
            && self.log_thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn stop(&mut self) {
        self.request_stop();
        if let Some(raw) = &mut self.raw {
            raw.stop();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.log_thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for ControlManager {
    fn drop(&mut self) {
        self.stop();
    }
}
fn create_wda() -> Result<Wda, imirror_input_wda::WdaError> {
    const ADDRESS: &str = "http://127.0.0.1:8100";
    if std::env::var("IMIRROR_EXPERIMENT_WDA_SHORT_TAP").as_deref() == Ok("1") {
        Wda::with_experimental_short_tap(ADDRESS)
    } else {
        Wda::new(ADDRESS)
    }
}
pub fn diagnostic_path() -> Option<std::path::PathBuf> {
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(i) = args.iter().position(|a| a == "--ble-status-file") {
        return args.get(i + 1).map(std::path::PathBuf::from);
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|root| std::path::PathBuf::from(root).join("iMirrorReach/control-status.json"))
}
