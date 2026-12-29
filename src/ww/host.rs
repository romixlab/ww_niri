//! What the API handlers need from the compositor. Handlers run as tasks on the loop without
//! access to its state; they hand a closure to the loop ([Run]), which calls it with `&mut` access
//! when idle, as niri's IPC does. Tests use a fake host instead of niri's `State`.

use std::rc::Rc;

use async_channel::Receiver;
use calloop::LoopHandle;
use ww_niri_api::{
    InputErrorOwned, ItemId, ItemInfoOwned, ItemOwned, Light, OutputOwned, OverlayError,
    PointerPosition, ShowOnlyOwned, Transition, WindowOwned,
};

use super::input::{Key, Op, TextKeys};

pub trait WwHost: 'static {
    fn windows(&mut self) -> Vec<WindowOwned>;
    fn window(&mut self, id: u64) -> Option<WindowOwned>;
    fn outputs(&mut self) -> Vec<OutputOwned>;
    /// Whether the outputs are lit.
    fn light(&mut self) -> Light;
    /// Lights the outputs or makes them dark.
    fn set_lit(&mut self, lit: bool);

    /// Each returns false when there is no such window.
    fn focus(&mut self, id: u64) -> bool;
    fn show_window(
        &mut self,
        id: u64,
        transition: Option<Transition>,
        fullscreen: Option<bool>,
    ) -> bool;
    fn close_window(&mut self, id: u64) -> bool;
    /// Hides the window, as `windows.hide`; true for one already hidden.
    fn hide_window(&mut self, id: u64) -> bool;
    fn set_fullscreen(&mut self, id: u64, on: bool) -> bool;

    /// Puts up connection `owner`'s overlay item `key` on `target` until `until`, as
    /// `overlay.put`; the item is checked.
    fn overlay_put(
        &mut self,
        owner: u64,
        key: String,
        target: super::overlay::Target,
        item: ItemOwned,
        until: Option<std::time::Instant>,
    ) -> Result<ItemId, OverlayError>;
    /// Lifts `owner`'s item `key`.
    fn overlay_lift(&mut self, owner: u64, key: String) -> Result<(), OverlayError>;
    /// Lifts a dismissible item, whoever owns it.
    fn overlay_dismiss(&mut self, id: ItemId) -> Result<(), OverlayError>;
    /// Lifts the items connection `owner` owns: it ended.
    fn overlay_lift_owned_by(&mut self, owner: u64);
    /// Every item, as `owner` sees them.
    fn overlay_list(&mut self, owner: u64) -> Vec<ItemInfoOwned>;
    /// Draws only the items the checked `filter` matches; `None`: all.
    fn overlay_set_show_only(&mut self, filter: Option<ShowOnlyOwned>);
    fn overlay_show_only(&mut self) -> Option<ShowOnlyOwned>;

    /// The keys the connections claimed.
    fn key_claims(&mut self) -> &mut super::keys::Claims;

    /// What every connection shares.
    fn services(&mut self) -> Rc<super::Services>;

    /// niri's IPC event stream, without the replay of the current state; `None` when niri runs
    /// without IPC.
    fn subscribe_events(&mut self) -> Option<Receiver<niri_ipc::Event>>;

    /// Creates the input devices when missing; whether the compositor has them yet.
    fn input_devices(&mut self) -> Result<bool, String>;
    /// Injects the steps in order; a motion off every output refuses them all.
    fn inject(&mut self, ops: &[Op]) -> Result<(), InputErrorOwned>;
    fn on_screen(&mut self, x: f64, y: f64) -> bool;
    /// A point of the window's surface in global space.
    fn window_point(&mut self, id: u64, x: f64, y: f64) -> Result<(f64, f64), InputErrorOwned>;
    fn pointer_position(&mut self) -> PointerPosition;
    /// Where a relative move of the pointer ends, counting moves injected and not yet seen.
    fn pointer_moved_by(&mut self, dx: f64, dy: f64) -> Result<(f64, f64), InputErrorOwned>;
    /// The key of the configured keymap that makes the keysym.
    fn key_for(&mut self, keysym: u32) -> Option<Key>;
    /// The keys of the keymap's layouts that type the keysyms; `Err` holds the index of one no
    /// layout has.
    fn text_keys(&mut self, keysyms: Vec<u32>) -> Result<TextKeys, usize>;
}

/// The outputs as the events stream last told of them.
#[derive(Default)]
pub struct OutputsSeen {
    /// niri's active output then.
    focused: Option<smithay::output::Output>,
    listed: Vec<OutputOwned>,
}

/// Runs a closure on the loop with the host.
pub type Run = Rc<dyn Fn(Box<dyn FnOnce(&mut dyn WwHost)>)>;

pub fn runner<D: WwHost>(handle: LoopHandle<'static, D>) -> Run {
    Rc::new(move |f| {
        handle.insert_idle(move |host: &mut D| f(host));
    })
}

/// Calls `f` on the loop and waits for its answer; `None` if the loop went away first.
pub async fn call<R: 'static>(
    run: &Run,
    f: impl FnOnce(&mut dyn WwHost) -> R + 'static,
) -> Option<R> {
    let (tx, rx) = async_channel::bounded(1);
    run(Box::new(move |host| {
        let _ = tx.try_send(f(host));
    }));
    rx.recv().await.ok()
}

/// niri's animation for an API transition.
pub fn animation(transition: Transition) -> niri_config::Animation {
    use niri_config::animations::{Curve as NiriCurve, EasingParams, Kind};
    use ww_niri_api::Curve;

    let curve = match transition.curve {
        Curve::Linear => NiriCurve::Linear,
        Curve::EaseOutQuad => NiriCurve::EaseOutQuad,
        // A curve from a newer client: the closest one this side knows.
        Curve::EaseOutCubic | Curve::Unknown(_) => NiriCurve::EaseOutCubic,
        Curve::EaseOutExpo => NiriCurve::EaseOutExpo,
    };
    niri_config::Animation {
        off: false,
        kind: Kind::Easing(EasingParams {
            duration_ms: u32::from(transition.duration.get()),
            curve,
        }),
    }
}

mod niri_state {
    use smithay::desktop::Window;
    use smithay::output::Output;
    use ww_niri_api::{
        EventOwned, InputErrorOwned, ItemId, ItemInfoOwned, ItemOwned, Light, OutputOwned,
        OverlayError, PointerPosition, ShowOnlyOwned, Transition, WindowId, WindowOwned,
        WorkspaceId,
    };

    use super::{Key, Op, TextKeys, WwHost};
    use crate::layout::LayoutElement as _;
    use crate::niri::State;
    use crate::utils::with_toplevel_role;
    use crate::window::mapped::MappedId;
    use crate::window::Mapped;

    fn make_window(
        mapped: &Mapped,
        output: Option<&Output>,
        workspace: Option<crate::layout::workspace::WorkspaceId>,
        hidden: bool,
    ) -> WindowOwned {
        let (title, app_id) = with_toplevel_role(mapped.toplevel(), |role| {
            (role.title.clone(), role.app_id.clone())
        });
        WindowOwned {
            id: WindowId(mapped.id().get()),
            app_id,
            title,
            pid: mapped.credentials().map(|c| c.pid as u32),
            workspace: workspace.map(|id| WorkspaceId(id.get())),
            output: output.map(|o| o.name()),
            focused: mapped.is_focused(),
            fullscreen: mapped.sizing_mode().is_fullscreen(),
            browser: None,
            hidden,
        }
    }

    impl State {
        fn ww_find(&self, id: u64) -> Option<Window> {
            self.niri.find_window_by_id(MappedId::specific(id))
        }

        /// Sends `OutputsChanged` when the outputs as `outputs.list` gives them changed: one
        /// came, went, changed mode, scale or position, or took the focus. Once per loop
        /// iteration, after niri refreshed its IPC outputs; `listed_changed`: niri marked them
        /// changed in this iteration.
        pub fn ww_refresh_outputs(&mut self, listed_changed: bool) {
            let focused = self.niri.layout.active_output().cloned();
            let seen = &self.niri.ww.outputs_seen;
            if !listed_changed && seen.focused == focused {
                return;
            }
            let listed = self.outputs();
            let seen = &mut self.niri.ww.outputs_seen;
            seen.focused = focused;
            if seen.listed == listed {
                return;
            }
            seen.listed = listed;
            self.niri.ww.services().hub.emit(EventOwned::OutputsChanged);
        }

        /// Tells the observers of `outputs.light` when it changed, whatever changed it: a client,
        /// a bind, a key, the end of a suspend. Once per loop iteration.
        pub fn ww_refresh_light(&mut self) {
            let light = Some(self.light());
            if self.niri.ww.light_seen != light {
                self.niri.ww.light_seen = light;
                self.niri.ww.services().hub.light_changed();
            }
        }
    }

    impl WwHost for State {
        fn windows(&mut self) -> Vec<WindowOwned> {
            let layout = &self.niri.layout;
            let mut windows = Vec::new();
            layout.with_windows(|mapped, output, workspace, _| {
                let hidden = layout.ww_is_hidden(&mapped.window);
                windows.push(make_window(mapped, output, workspace, hidden));
            });
            windows
        }

        fn window(&mut self, id: u64) -> Option<WindowOwned> {
            let layout = &self.niri.layout;
            let mut found = None;
            layout.with_windows(|mapped, output, workspace, _| {
                if mapped.id().get() == id {
                    let hidden = layout.ww_is_hidden(&mapped.window);
                    found = Some(make_window(mapped, output, workspace, hidden));
                }
            });
            found
        }

        /// By name: niri keeps them in a map whose order changes as it rebuilds it.
        fn outputs(&mut self) -> Vec<OutputOwned> {
            let focused = self.niri.layout.active_output().map(|o| o.name());
            let outputs = self.backend.ipc_outputs();
            let outputs = outputs.lock().unwrap();
            let mut listed: Vec<OutputOwned> = outputs
                .values()
                .map(|o| {
                    let mode = o.current_mode.and_then(|i| o.modes.get(i));
                    let scale = o.logical.as_ref().map_or(1., |l| l.scale);
                    OutputOwned {
                        name: o.name.clone(),
                        make: o.make.clone(),
                        model: o.model.clone(),
                        width: mode.map_or(0, |m| m.width).into(),
                        height: mode.map_or(0, |m| m.height).into(),
                        refresh: mode.map_or(0, |m| m.refresh_rate).into(),
                        scale: ((scale * 100.).round() as u16).into(),
                        focused: focused.as_deref() == Some(o.name.as_str()),
                    }
                })
                .collect();
            listed.sort_by(|a, b| a.name.cmp(&b.name));
            listed
        }

        fn light(&mut self) -> Light {
            Light {
                lit: self.niri.monitors_active,
                since_start: !self.niri.ww.light_switched,
            }
        }

        fn set_lit(&mut self, lit: bool) {
            if lit {
                self.niri.activate_monitors(&mut self.backend);
            } else {
                self.niri.deactivate_monitors(&mut self.backend);
            }
        }

        fn focus(&mut self, id: u64) -> bool {
            let Some(window) = self.ww_find(id) else {
                return false;
            };
            self.focus_window(&window);
            true
        }

        fn show_window(
            &mut self,
            id: u64,
            transition: Option<Transition>,
            fullscreen: Option<bool>,
        ) -> bool {
            let Some(window) = self.ww_find(id) else {
                return false;
            };
            if self.niri.layout.ww_unhide_window(&window) {
                self.niri.queue_redraw_all();
            }
            self.focus_window_with_anim_config(&window, transition.map(super::animation));
            if let Some(on) = fullscreen {
                self.niri.layout.set_fullscreen(&window, on);
                self.niri.queue_redraw_all();
            }
            true
        }

        fn close_window(&mut self, id: u64) -> bool {
            match self.niri.find_mapped_output_by_id(MappedId::specific(id)) {
                Some((mapped, _)) => {
                    mapped.toplevel().send_close();
                    true
                }
                None => false,
            }
        }

        fn hide_window(&mut self, id: u64) -> bool {
            let Some(window) = self.ww_find(id) else {
                return false;
            };
            if self.niri.layout.ww_hide_window(&window) {
                self.niri.queue_redraw_all();
            }
            true
        }

        fn set_fullscreen(&mut self, id: u64, on: bool) -> bool {
            let Some(window) = self.ww_find(id) else {
                return false;
            };
            self.niri.layout.set_fullscreen(&window, on);
            self.niri.queue_redraw_all();
            true
        }

        fn overlay_put(
            &mut self,
            owner: u64,
            key: String,
            target: crate::ww::overlay::Target,
            item: ItemOwned,
            until: Option<std::time::Instant>,
        ) -> Result<ItemId, OverlayError> {
            self.ww_overlay_put(owner, &key, target, item, until)
        }

        fn overlay_lift(&mut self, owner: u64, key: String) -> Result<(), OverlayError> {
            self.ww_overlay_lift(owner, &key)
        }

        fn overlay_dismiss(&mut self, id: ItemId) -> Result<(), OverlayError> {
            self.ww_overlay_dismiss(id)
        }

        fn overlay_lift_owned_by(&mut self, owner: u64) {
            self.ww_overlay_lift_owned_by(owner);
        }

        fn overlay_list(&mut self, owner: u64) -> Vec<ItemInfoOwned> {
            self.ww_overlay_list(owner)
        }

        fn overlay_set_show_only(&mut self, filter: Option<ShowOnlyOwned>) {
            self.ww_overlay_set_show_only(filter);
        }

        fn overlay_show_only(&mut self) -> Option<ShowOnlyOwned> {
            self.ww_overlay_show_only()
        }

        fn key_claims(&mut self) -> &mut crate::ww::keys::Claims {
            &mut self.niri.ww.key_claims
        }

        fn services(&mut self) -> std::rc::Rc<crate::ww::Services> {
            self.niri.ww.services()
        }

        fn subscribe_events(&mut self) -> Option<async_channel::Receiver<niri_ipc::Event>> {
            Some(self.niri.ipc_server.as_ref()?.subscribe_internal())
        }

        fn input_devices(&mut self) -> Result<bool, String> {
            self.ww_input_devices()
        }

        fn inject(&mut self, ops: &[Op]) -> Result<(), InputErrorOwned> {
            self.ww_inject(ops)
        }

        fn on_screen(&mut self, x: f64, y: f64) -> bool {
            self.ww_on_screen(x, y)
        }

        fn window_point(&mut self, id: u64, x: f64, y: f64) -> Result<(f64, f64), InputErrorOwned> {
            self.ww_window_point(id, x, y)
        }

        fn pointer_position(&mut self) -> PointerPosition {
            self.ww_pointer_position()
        }

        fn pointer_moved_by(&mut self, dx: f64, dy: f64) -> Result<(f64, f64), InputErrorOwned> {
            self.ww_pointer_moved_by(dx, dy)
        }

        fn key_for(&mut self, keysym: u32) -> Option<Key> {
            self.ww_key_for(keysym)
        }

        fn text_keys(&mut self, keysyms: Vec<u32>) -> Result<TextKeys, usize> {
            self.ww_text_keys(&keysyms)
        }
    }
}
