//! Handlers of `ww_niri_api::WwNiri`, one [Server] per connection. Started from `ww api scaffold
//! ww_niri_api --alloc --use-async`; handlers not done yet answer `Unimplemented`.

use std::rc::Rc;

use wire_weaver::prelude::*;
use wire_weaver::ww_api::mount::{MountNameOwned, MountPresenceOwned};
use wire_weaver_server::mount::Forwarder;
use ww_client_server::mount::{MountAnswer, MountRequest};
use ww_client_server::ResourceIndex;
use ww_stream::totals::TotalsRx;

use super::follow::{Next, Sources};
use super::host::{call, Run, WwHost};
use super::hub::{Hub, Mark};
use super::input::Input;
use super::mounts::{Connector, MountClock};
use super::players::Action;
use super::{Audio, Browsers, Players, Services};

type InputRes<'a> = Result<(), Error<'a, ww_niri_api::InputErrorOwned>>;

/// Who a connection serves, for the log: the medium, and the client as the transport saw it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Peer {
    WebSocket(wire_weaver::Peer),
    Udp(wire_weaver::Peer),
}

impl std::fmt::Display for Peer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (medium, peer) = match self {
            Self::WebSocket(peer) => ("", peer),
            Self::Udp(peer) => ("udp ", peer),
        };
        match peer {
            wire_weaver::Peer::Addr(addr) => write!(f, "{medium}{addr}"),
            other => write!(f, "{medium}{other:?}"),
        }
    }
}

pub struct Server {
    /// Observed properties: what the client observes and when it is due.
    pub observe: api_impl::ObserveState,
    pub run: Run,
    pub peer: Peer,
    pub hub: Rc<Hub>,
    pub browsers: Rc<Browsers>,
    pub players: Rc<Players>,
    pub audio: Rc<Audio>,
    /// The live players as `valid_indices` last answered them.
    player_ids: Vec<UNib32>,
    /// The client opened the `events` stream.
    pub events_open: bool,
    /// What the client injects, and holds down.
    pub input: Input,
    /// This connection's id, for what it holds and the overlay items it owns.
    pub holder: u64,
    /// Where the `input.pointer.motion` writes are.
    motion: TotalsRx<ww_niri_api::Delta>,
    /// What the connection follows between requests.
    pub sources: Sources,
    /// What happened and waits for the backend's next poll.
    pub due: Option<Next>,
    /// What observed properties are serialized into.
    pub observe_buf: Vec<u8>,
    /// The `ext` mount slots.
    pub ext: Rc<super::mounts::ExtMounts>,
    /// This connection's links to the mounted programs.
    pub forwarder: Forwarder<Connector, MountClock>,
    /// The `ext` indices as `valid_indices` last answered them.
    ext_valid: Vec<UNib32>,
    /// The `ext` indices this client knows of: listed when it connected, or announced since.
    pub ext_known: std::collections::BTreeSet<u32>,
}

impl Server {
    pub fn new(
        run: Run,
        peer: Peer,
        services: Rc<Services>,
        forwarder: Forwarder<Connector, MountClock>,
    ) -> Self {
        Self {
            ext_known: services.ext.indices().iter().map(|index| index.0).collect(),
            ext: services.ext.clone(),
            forwarder,
            ext_valid: Vec::new(),
            observe: api_impl::ObserveState::new(Default::default()),
            input: Input::new(run.clone(), services.io.clone()),
            run,
            peer,
            hub: services.hub.clone(),
            browsers: services.browsers.clone(),
            players: services.players.clone(),
            audio: services.audio.clone(),
            player_ids: Vec::new(),
            events_open: false,
            holder: services.next_holder(),
            motion: TotalsRx::new(),
            sources: Sources::new(&services.hub, &services.audio),
            due: None,
            observe_buf: vec![0; super::serve::MESSAGE_LEN_MAX],
        }
    }

    /// Marks the observed element properties an event of the ww side changes.
    pub async fn mark(&mut self, mark: &Mark) {
        use ww_niri_api::{BrowserSlot, EventOwned, PlayerSourceOwned};

        let event = match mark {
            Mark::Event(event) => event,
            Mark::Playback(player) => {
                self.mark_changed_media_players_playback_state([UNib32(player.0).into()]);
                if let Some(PlayerSourceOwned::Browser(BrowserSlot(slot))) =
                    self.players.source_of(player.0).await
                {
                    self.mark_changed_browsers_playback_state([UNib32(u32::from(slot)).into()]);
                }
                return;
            }
            Mark::Browser(slot) => {
                self.mark_changed_browsers_state([UNib32(u32::from(*slot)).into()]);
                return;
            }
            Mark::ShowOnly => {
                self.mark_changed_overlay_show_only();
                return;
            }
            Mark::Light => {
                self.mark_changed_outputs_light();
                return;
            }
        };
        match event {
            EventOwned::PlayerAppeared(info) => {
                if let PlayerSourceOwned::Browser(BrowserSlot(slot)) = info.source {
                    self.mark_changed_browsers_state([UNib32(u32::from(slot)).into()]);
                    self.mark_changed_browsers_playback_state([UNib32(u32::from(slot)).into()]);
                }
            }
            EventOwned::PlayerGone(player) => {
                self.element_removed_media_players([UNib32(player.0).into()]);
                // A slot's player may have gone: its state says so.
                for slot in 0..self.browsers.count() {
                    self.mark_changed_browsers_state([UNib32(u32::from(slot)).into()]);
                    self.mark_changed_browsers_playback_state([UNib32(u32::from(slot)).into()]);
                }
            }
            EventOwned::BrowserStarted(BrowserSlot(slot))
            | EventOwned::BrowserStopped {
                slot: BrowserSlot(slot),
                ..
            } => {
                self.mark_changed_browsers_state([UNib32(u32::from(*slot)).into()]);
                self.mark_changed_browsers_playback_state([UNib32(u32::from(*slot)).into()]);
            }
            _ => (),
        }
    }

    /// After missed events: every observed element property may have changed.
    pub fn mark_all(&mut self) {
        for slot in 0..self.browsers.count() {
            self.mark_changed_browsers_state([UNib32(u32::from(slot)).into()]);
            self.mark_changed_browsers_playback_state([UNib32(u32::from(slot)).into()]);
        }
        for id in self.players.ids() {
            self.mark_changed_media_players_playback_state([UNib32(id).into()]);
        }
        self.mark_changed_outputs_light();
    }

    async fn window_op(
        &self,
        f: impl FnOnce(&mut dyn WwHost) -> bool + 'static,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::WindowError>>> {
        match call(&self.run, f).await {
            Some(true) => RpcResult::Ready(Ok(())),
            Some(false) => RpcResult::Ready(Err(ww_niri_api::WindowError::NoSuchWindow.into())),
            None => Unimplemented.into(),
        }
    }

    /// The slot's window, found by its Firefox's pid.
    async fn browser_window(&self, slot: u8) -> Option<ww_niri_api::WindowOwned> {
        let pid = self.browsers.pid(slot)?;
        call(&self.run, move |host| {
            host.windows().into_iter().find(|w| w.pid == Some(pid))
        })
        .await
        .flatten()
    }

    /// A browser slot's current player: the one of its Firefox process.
    fn browser_player(&self, slot: u8) -> Result<u32, ww_niri_api::MediaErrorOwned> {
        self.browsers
            .pid(slot)
            .and_then(|pid| self.players.of_pid(pid))
            .map(|id| id.0)
            .ok_or(ww_niri_api::MediaErrorOwned::NoPlayer)
    }

    async fn browser_act(
        &self,
        index_chain: [ResourceIndex; 1],
        action: Action,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        let res = match self.browser_player(index_chain[0].get().0 as u8) {
            // Gone in between: as if it had never played.
            Ok(id) => (self.players.act(id, action).await)
                .unwrap_or(Err(ww_niri_api::MediaErrorOwned::NoPlayer)),
            Err(err) => Err(err),
        };
        RpcResult::Ready(res.map_err(Into::into))
    }

    async fn player_act(
        &self,
        index_chain: [ResourceIndex; 1],
        action: Action,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        // A player gone since the index check: as if it never played.
        RpcResult::Ready(
            (self.players.act(index_chain[0].get().0, action).await)
                .unwrap_or(Err(ww_niri_api::MediaErrorOwned::NoPlayer))
                .map_err(Into::into),
        )
    }

    /// Marks a browser slot's window.
    pub fn mark_browser(&self, window: &mut ww_niri_api::WindowOwned) {
        window.browser = window.pid.and_then(|pid| self.browsers.slot_of_pid(pid));
    }

    // ---- ww_niri_api::WwNiri at root ----

    /// niri version, ww_niri version, hostname.
    async fn info(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> RpcResult<ww_niri_api::InfoOwned> {
        let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        RpcResult::Ready(ww_niri_api::InfoOwned {
            niri_version: crate::utils::version(),
            ww_niri_version: env!("CARGO_PKG_VERSION").to_owned(),
            hostname: hostname.trim().to_owned(),
        })
    }

    /// Valid indices of `browsers[]`.
    fn valid_indices_root_browsers(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..u32::from(self.browsers.count()))
    }

    /// Windows, outputs, browsers and players coming and going, in order. After
    /// [Event::Resync] the client lists again.
    ///
    /// Opens the stream (a new session): `Ok` / `Ready` starts it.
    async fn events(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.events_open = true;
        RpcResult::Ready(())
    }

    /// The host closed the stream.
    async fn close_events(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        self.events_open = false;
    }

    async fn sideband_events(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        // TODO: None sends no reply
        None
    }

    // ---- ww_niri_api::Windows at windows ----

    async fn windows_list(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> RpcResult<Vec<ww_niri_api::WindowOwned>> {
        match call(&self.run, |host| host.windows()).await {
            Some(mut windows) => {
                windows.iter_mut().for_each(|w| self.mark_browser(w));
                RpcResult::Ready(windows)
            }
            None => Unimplemented.into(),
        }
    }

    /// Brings the window on screen: switches to its workspace and output, scrolls to its column
    /// and focuses it. `transition: None` uses niri's configured animations; `fullscreen` sets
    /// fullscreen on the way when given.
    async fn windows_show(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        id: ww_niri_api::WindowId,
        transition: Option<ww_niri_api::Transition>,
        fullscreen: Option<bool>,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::WindowError>>> {
        self.window_op(move |host| host.show_window(id.0, transition, fullscreen))
            .await
    }

    /// Keyboard focus only, as niri's `focus-window`.
    async fn windows_focus(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        id: ww_niri_api::WindowId,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::WindowError>>> {
        self.window_op(move |host| host.focus(id.0)).await
    }

    /// Asks the app to close the window; the app may refuse or ask first.
    async fn windows_close(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        id: ww_niri_api::WindowId,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::WindowError>>> {
        self.window_op(move |host| host.close_window(id.0)).await
    }

    async fn windows_set_fullscreen(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        id: ww_niri_api::WindowId,
        on: bool,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::WindowError>>> {
        self.window_op(move |host| host.set_fullscreen(id.0, on))
            .await
    }

    async fn windows_hide(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        id: ww_niri_api::WindowId,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::WindowError>>> {
        self.window_op(move |host| host.hide_window(id.0)).await
    }

    // ---- ww_niri_api::Outputs at outputs ----

    async fn outputs_list(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> RpcResult<Vec<ww_niri_api::OutputOwned>> {
        match call(&self.run, |host| host.outputs()).await {
            Some(outputs) => RpcResult::Ready(outputs),
            None => Unimplemented.into(),
        }
    }

    async fn get_outputs_light(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<ww_niri_api::Light, CommonError<'_>> {
        match call(&self.run, |host| host.light()).await {
            Some(light) => GetResult::Value(light),
            None => Unimplemented.into(),
        }
    }

    /// Lights every output, or makes them dark.
    async fn outputs_set_lit(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        lit: bool,
    ) -> RpcResult<()> {
        info!("ww: {} switches the outputs, lit: {lit}", self.peer);
        match call(&self.run, move |host| host.set_lit(lit)).await {
            Some(()) => RpcResult::Ready(()),
            None => Unimplemented.into(),
        }
    }

    // ---- ww_niri_api::Apps at apps ----

    /// Runs `argv` as the compositor's user, as niri's `spawn` does: no shell, `argv[0]` looked
    /// up in PATH. Any command is allowed.
    async fn apps_launch(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        argv: Vec<String>,
    ) -> RpcResult<Result<ww_niri_api::Launched, Error<'_, ww_niri_api::LaunchErrorOwned>>> {
        use ww_niri_api::{LaunchErrorOwned, Launched};

        if argv.is_empty() {
            return RpcResult::Ready(Err(LaunchErrorOwned::EmptyArgv.into()));
        }
        // Any command runs: every launch is on record with who asked.
        info!("ww: {} launches {argv:?}", self.peer);

        // Spawning blocks for some milliseconds: off the loop.
        let (tx, rx) = async_channel::bounded(1);
        let spawned = std::thread::Builder::new()
            .name("ww launch".to_owned())
            .spawn(move || {
                let _ = tx.try_send(crate::utils::spawning::spawn_with_pid(&argv));
            });
        let res = match spawned {
            Ok(_) => rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(std::io::ErrorKind::Other.into())),
            Err(err) => Err(err),
        };
        RpcResult::Ready(match res {
            Ok(Some(pid)) => Ok(Launched { pid }),
            // The `ww` feature enables `systemd`, whose spawn hands the pid back.
            Ok(None) => Err((LaunchErrorOwned::Spawn("pid unknown".to_owned())).into()),
            Err(err) => {
                debug!("ww: launch for {} failed: {err}", self.peer);
                Err((LaunchErrorOwned::Spawn(err.to_string())).into())
            }
        })
    }

    // ---- ww_niri_api::Browser at browsers[] ----

    /// Launches the slot's Firefox (kiosk, its profile, `about:blank`) and returns when it can be
    /// driven.
    async fn browsers_start(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
        fullscreen: bool,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::BrowserErrorOwned>>> {
        let slot = index_chain[0].get().0 as u8;
        RpcResult::Ready(
            self.browsers
                .start(slot, fullscreen)
                .await
                .map_err(Into::into),
        )
    }

    /// Loads `url` (http or https) in the slot's tab and returns when the navigation is
    /// committed.
    async fn browsers_open(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
        url: String,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::BrowserErrorOwned>>> {
        let slot = index_chain[0].get().0 as u8;
        RpcResult::Ready(self.browsers.open(slot, &url).await.map_err(Into::into))
    }

    /// Ends the slot's Firefox; its profile stays.
    async fn browsers_stop(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::BrowserErrorOwned>>> {
        RpcResult::Ready(
            self.browsers
                .stop(index_chain[0].get().0 as u8)
                .await
                .map_err(Into::into),
        )
    }

    /// Shows the slot's window, as [Windows::show].
    async fn browsers_show(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
        transition: Option<ww_niri_api::Transition>,
        fullscreen: Option<bool>,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::BrowserErrorOwned>>> {
        use ww_niri_api::BrowserErrorOwned;

        let slot = index_chain[0].get().0 as u8;
        if self.browsers.pid(slot).is_none() {
            return RpcResult::Ready(Err(BrowserErrorOwned::NotRunning.into()));
        }
        let Some(window) = self.browser_window(slot).await else {
            return RpcResult::Ready(Err(BrowserErrorOwned::NoWindow.into()));
        };
        let id = window.id.0;
        match call(&self.run, move |host| {
            host.show_window(id, transition, fullscreen)
        })
        .await
        {
            Some(true) => RpcResult::Ready(Ok(())),
            // Closed in between.
            Some(false) => RpcResult::Ready(Err(BrowserErrorOwned::NoWindow.into())),
            None => Unimplemented.into(),
        }
    }

    /// Phase, URL, window and current player of the slot.
    async fn get_browsers_state(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<ww_niri_api::BrowserStateOwned, CommonError<'_>> {
        let slot = index_chain[0].get().0 as u8;
        let window = self.browser_window(slot).await;
        let mut state = self.browsers.state(slot, window.as_ref());
        state.player = self.browser_player(slot).ok().map(ww_niri_api::PlayerId);
        Value(state)
    }

    // ---- ww_niri_api::Playback at browsers[].playback ----

    /// Status, track, position and capabilities.
    async fn get_browsers_playback_state(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<ww_niri_api::PlaybackStateOwned, CommonError<'_>> {
        let state = match self.browser_player(index_chain[0].get().0 as u8) {
            Ok(id) => self.players.state(id).await.and_then(Result::ok),
            Err(_) => None,
        };
        // Nothing playing: stopped, no track.
        Value(state.unwrap_or_else(stopped))
    }

    async fn browsers_playback_play(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.browser_act(index_chain, Action::Play).await
    }

    async fn browsers_playback_pause(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.browser_act(index_chain, Action::Pause).await
    }

    async fn browsers_playback_play_pause(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.browser_act(index_chain, Action::PlayPause).await
    }

    async fn browsers_playback_stop(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.browser_act(index_chain, Action::Stop).await
    }

    async fn browsers_playback_next(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.browser_act(index_chain, Action::Next).await
    }

    async fn browsers_playback_previous(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.browser_act(index_chain, Action::Previous).await
    }

    /// Relative, MPRIS `Seek`; negative goes back.
    async fn browsers_playback_seek(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
        by: exact_units::Fixed<
            exact_units::units::Second,
            exact_units::prefix::Micro,
            i64,
            exact_units::Unbounded,
        >,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.browser_act(index_chain, Action::Seek(by.get())).await
    }

    /// Absolute, MPRIS `SetPosition` on the current track.
    async fn browsers_playback_set_position(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
        at: exact_units::Fixed<
            exact_units::units::Second,
            exact_units::prefix::Micro,
            u64,
            exact_units::Unbounded,
        >,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.browser_act(index_chain, Action::SetPosition(at.get()))
            .await
    }

    // ---- ww_niri_api::Media at media ----

    /// Valid indices of `media.players[]`.
    fn valid_indices_root_media_players(&mut self) -> ValidIndices<'_> {
        self.player_ids = self.players.ids().into_iter().map(UNib32).collect();
        ValidIndices::List(RefVec::Slice {
            slice: &self.player_ids,
        })
    }

    async fn media_list(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> RpcResult<Vec<ww_niri_api::PlayerInfoOwned>> {
        RpcResult::Ready(self.players.list().await)
    }

    // ---- ww_niri_api::Player at media.players[] ----

    /// Where the player comes from: a browser slot, or a window or app.
    async fn get_media_players_source(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<ww_niri_api::PlayerSourceOwned, CommonError<'_>> {
        let source = self.players.source_of(index_chain[0].get().0).await;
        Value(source.unwrap_or(ww_niri_api::PlayerSourceOwned::App { pid: None }))
    }

    // ---- ww_niri_api::Playback at media.players[].playback ----

    /// Status, track, position and capabilities.
    async fn get_media_players_playback_state(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<ww_niri_api::PlaybackStateOwned, CommonError<'_>> {
        let state = self.players.state(index_chain[0].get().0).await;
        Value(state.and_then(Result::ok).unwrap_or_else(stopped))
    }

    async fn media_players_playback_play(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.player_act(index_chain, Action::Play).await
    }

    async fn media_players_playback_pause(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.player_act(index_chain, Action::Pause).await
    }

    async fn media_players_playback_play_pause(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.player_act(index_chain, Action::PlayPause).await
    }

    async fn media_players_playback_stop(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.player_act(index_chain, Action::Stop).await
    }

    async fn media_players_playback_next(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.player_act(index_chain, Action::Next).await
    }

    async fn media_players_playback_previous(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.player_act(index_chain, Action::Previous).await
    }

    /// Relative, MPRIS `Seek`; negative goes back.
    async fn media_players_playback_seek(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
        by: exact_units::Fixed<
            exact_units::units::Second,
            exact_units::prefix::Micro,
            i64,
            exact_units::Unbounded,
        >,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.player_act(index_chain, Action::Seek(by.get())).await
    }

    /// Absolute, MPRIS `SetPosition` on the current track.
    async fn media_players_playback_set_position(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
        at: exact_units::Fixed<
            exact_units::units::Second,
            exact_units::prefix::Micro,
            u64,
            exact_units::Unbounded,
        >,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::MediaErrorOwned>>> {
        self.player_act(index_chain, Action::SetPosition(at.get()))
            .await
    }

    // ---- ww_niri_api::Audio at audio ----

    /// The default sink's volume, up to 150 %.
    async fn set_audio_volume(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: ww_niri_api::Volume,
    ) -> SetResult<CommonError<'_>> {
        // observers get it after `SetResult::Set`: the generated code calls
        // `mark_changed_audio_volume()`
        audio_set(self.audio.set_volume(value.get()).await)
    }

    /// The default sink's volume, up to 150 %.
    async fn get_audio_volume(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<ww_niri_api::Volume, CommonError<'_>> {
        match self.audio.sink() {
            Some(sink) => ww_niri_api::Volume::try_new(sink.volume).map_or(
                GetResult::GetError(audio_unavailable("no default sink")),
                GetResult::Value,
            ),
            None => GetResult::GetError(audio_unavailable("no default sink")),
        }
    }

    async fn set_audio_muted(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        // observers get it after `SetResult::Set`: the generated code calls
        // `mark_changed_audio_muted()`
        audio_set(self.audio.set_muted(value).await)
    }

    async fn get_audio_muted(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        match self.audio.sink() {
            Some(sink) => GetResult::Value(sink.muted),
            None => GetResult::GetError(audio_unavailable("no default sink")),
        }
    }

    /// The default sink, to show where the sound goes.
    async fn get_audio_sink(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<ww_niri_api::SinkOwned, CommonError<'_>> {
        match self.audio.sink() {
            Some(sink) => GetResult::Value(ww_niri_api::SinkOwned {
                name: sink.name,
                description: sink.description,
            }),
            None => GetResult::GetError(audio_unavailable("no default sink")),
        }
    }

    // ---- ww_niri_api::Overlay at overlay ----

    /// Puts up this connection's item `key`, or changes it, after checking it; a slot's window
    /// is found now.
    async fn overlay_put(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        key: String,
        item: ww_niri_api::ItemOwned,
    ) -> RpcResult<Result<ww_niri_api::ItemId, Error<'_, ww_niri_api::OverlayError>>> {
        use ww_niri_api::{OverlayError, SurfaceOwned};

        use super::overlay::Target;

        let lasts = match item.check(&key) {
            Ok(lasts) => lasts,
            Err(err) => return RpcResult::Ready(Err(err.into())),
        };
        let target = match &item.place.on {
            SurfaceOwned::Window(id) => Target::Window(id.0),
            SurfaceOwned::Slot(slot) => match self.browser_window(slot.0).await {
                Some(window) => Target::Window(window.id.0),
                None => return RpcResult::Ready(Err(OverlayError::NoSuchWindow.into())),
            },
            SurfaceOwned::Output(name) => Target::Output(name.clone()),
            SurfaceOwned::Unknown(_) => {
                unreachable!("ItemOwned::check refuses a surface this side does not know")
            }
        };
        let until = lasts.map(|lasts| std::time::Instant::now() + lasts);
        let owner = self.holder;
        match call(&self.run, move |host| {
            host.overlay_put(owner, key, target, item, until)
        })
        .await
        {
            Some(res) => RpcResult::Ready(res.map_err(Into::into)),
            None => Unimplemented.into(),
        }
    }

    /// Lifts this connection's item `key`.
    async fn overlay_lift(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        key: String,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::OverlayError>>> {
        let owner = self.holder;
        match call(&self.run, move |host| host.overlay_lift(owner, key)).await {
            Some(res) => RpcResult::Ready(res.map_err(Into::into)),
            None => Unimplemented.into(),
        }
    }

    /// Lifts a dismissible item, whoever owns it.
    async fn overlay_dismiss(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        id: ww_niri_api::ItemId,
    ) -> RpcResult<Result<(), Error<'_, ww_niri_api::OverlayError>>> {
        info!("ww: {} dismisses overlay item {}", self.peer, id.0);
        match call(&self.run, move |host| host.overlay_dismiss(id)).await {
            Some(res) => RpcResult::Ready(res.map_err(Into::into)),
            None => Unimplemented.into(),
        }
    }

    /// Every item, front to back, with `own` set on this connection's.
    async fn overlay_list(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> RpcResult<Vec<ww_niri_api::ItemInfoOwned>> {
        let owner = self.holder;
        match call(&self.run, move |host| host.overlay_list(owner)).await {
            Some(items) => RpcResult::Ready(items),
            None => Unimplemented.into(),
        }
    }

    /// Draws only the items the filter matches, for every connection.
    async fn set_overlay_show_only(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Option<ww_niri_api::ShowOnlyOwned>,
    ) -> SetResult<Error<'_, ww_niri_api::OverlayError>> {
        if let Some(Err(err)) = value.as_ref().map(ww_niri_api::ShowOnlyOwned::check) {
            return SetResult::SetError(err.into());
        }
        info!("ww: {} shows only {value:?} of the overlay", self.peer);
        match call(&self.run, move |host| host.overlay_set_show_only(value)).await {
            Some(()) => SetResult::Set,
            None => Unimplemented.into(),
        }
    }

    async fn get_overlay_show_only(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Option<ww_niri_api::ShowOnlyOwned>, Error<'_, ww_niri_api::OverlayError>> {
        match call(&self.run, |host| host.overlay_show_only()).await {
            Some(filter) => GetResult::Value(filter),
            None => Unimplemented.into(),
        }
    }

    // ---- ww_niri_api::Input at input ----

    /// Where the pointer is, and the window under it with the point in its own coordinates.
    /// Observers hear when either changes, whatever moved the pointer or the window.
    async fn get_input_pointer_position(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<ww_niri_api::PointerPosition, CommonError<'_>> {
        match self.input.position().await {
            Some(position) => GetResult::Value(position),
            None => GetResult::GetError(CommonError::WrongState {
                reason: Detail::text("compositor gone"),
            }),
        }
    }

    async fn input_pointer_move_to(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        to: ww_niri_api::Point,
    ) -> RpcResult<InputRes<'_>> {
        RpcResult::Ready(self.input.move_to(to).await.map_err(Into::into))
    }

    async fn input_pointer_move_by(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        dx: ww_niri_api::Px,
        dy: ww_niri_api::Px,
    ) -> RpcResult<InputRes<'_>> {
        RpcResult::Ready(self.input.move_by(dx, dy).await.map_err(Into::into))
    }

    async fn write_input_pointer_motion(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        motion: Totals<ww_niri_api::Delta>,
    ) {
        let Some(change) = self.motion.receive(motion) else {
            return;
        };
        // A sink has no reply: an off-screen pointer is only logged.
        if let Err(err) = self.input.move_by(change.dx, change.dy).await {
            debug!("ww: motion from {} not applied: {err:?}", self.peer);
        }
    }

    async fn sideband_input_pointer_motion(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        None
    }

    async fn input_pointer_click(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        at: Option<ww_niri_api::Point>,
        button: ww_niri_api::Button,
        count: u8,
        modifiers: ww_niri_api::Modifiers,
    ) -> RpcResult<InputRes<'_>> {
        RpcResult::Ready(
            self.input
                .click(at, button, count, modifiers)
                .await
                .map_err(Into::into),
        )
    }

    async fn input_pointer_press(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        button: ww_niri_api::Button,
        hold: Option<exact_units::Millis<u16>>,
    ) -> RpcResult<InputRes<'_>> {
        RpcResult::Ready(self.input.press(button, hold).await.map_err(Into::into))
    }

    async fn input_pointer_release(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        button: ww_niri_api::Button,
    ) -> RpcResult<InputRes<'_>> {
        RpcResult::Ready(self.input.release(button).await.map_err(Into::into))
    }

    async fn input_pointer_drag(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        from: ww_niri_api::Point,
        to: ww_niri_api::Point,
        button: ww_niri_api::Button,
        duration: exact_units::Millis<u16>,
    ) -> RpcResult<InputRes<'_>> {
        let time = std::time::Duration::from_millis(u64::from(duration.get()));
        RpcResult::Ready(
            self.input
                .drag(from, to, button, time)
                .await
                .map_err(Into::into),
        )
    }

    async fn input_pointer_scroll(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        at: Option<ww_niri_api::Point>,
        dx: i16,
        dy: i16,
        modifiers: ww_niri_api::Modifiers,
    ) -> RpcResult<InputRes<'_>> {
        RpcResult::Ready(
            self.input
                .scroll(at, dx, dy, modifiers)
                .await
                .map_err(Into::into),
        )
    }

    async fn input_keyboard_type_text(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        text: String,
    ) -> RpcResult<InputRes<'_>> {
        // The text may be a password: its length only.
        info!(
            "ww: {} types {} characters",
            self.peer,
            text.chars().count()
        );
        RpcResult::Ready(self.input.type_text(&text).await.map_err(Into::into))
    }

    async fn input_keyboard_press_keys(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        combo: String,
    ) -> RpcResult<InputRes<'_>> {
        info!("ww: {} presses {combo}", self.peer);
        RpcResult::Ready(self.input.press_keys(&combo).await.map_err(Into::into))
    }

    async fn input_keyboard_key_down(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        key: String,
        hold: Option<exact_units::Millis<u16>>,
    ) -> RpcResult<InputRes<'_>> {
        RpcResult::Ready(self.input.key_down(&key, hold).await.map_err(Into::into))
    }

    async fn input_keyboard_key_up(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        key: String,
    ) -> RpcResult<InputRes<'_>> {
        RpcResult::Ready(self.input.key_up(&key).await.map_err(Into::into))
    }

    /// Replaces this connection's claims, after checking them.
    async fn input_keyboard_claim_keys(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        claims: Vec<ww_niri_api::KeyClaimOwned>,
        lasts: exact_units::Millis<u32>,
    ) -> RpcResult<InputRes<'_>> {
        let checked = ww_niri_api::KeyClaimOwned::check_all(&claims, lasts)
            .and_then(|lasts| Ok((super::keys::resolve(claims)?, lasts)));
        let (claims, lasts) = match checked {
            Ok(checked) => checked,
            Err(err) => return RpcResult::Ready(Err(err.into())),
        };
        // Renewed every few seconds: not for the info log.
        debug!("ww: {} claims {} keys", self.peer, claims.len());
        let owner = self.holder;
        let now = std::time::Instant::now();
        match call(&self.run, move |host| {
            host.key_claims().set(owner, claims, now + lasts, now);
        })
        .await
        {
            Some(()) => RpcResult::Ready(Ok(())),
            None => Unimplemented.into(),
        }
    }

    /// Every connection's claims, with `own` set on this connection's.
    async fn input_keyboard_claimed_keys(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> RpcResult<Vec<ww_niri_api::KeyClaimInfoOwned>> {
        let owner = self.holder;
        let now = std::time::Instant::now();
        match call(&self.run, move |host| host.key_claims().list(owner, now)).await {
            Some(claims) => RpcResult::Ready(claims),
            None => Unimplemented.into(),
        }
    }

    fn valid_indices_root_ext(&mut self) -> ValidIndices<'_> {
        self.ext_valid = self.ext.indices();
        ValidIndices::List(RefVec::Slice {
            slice: &self.ext_valid,
        })
    }

    async fn get_ext_presence(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountPresenceOwned, CommonError<'_>> {
        Value(self.ext.presence(index_chain[0].get().0))
    }

    async fn ext_request(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        _index_chain: [ResourceIndex; 1],
        request: MountRequest<'_, '_>,
    ) -> MountAnswer<'_> {
        self.forwarder.forward(cx.call(), &request)
    }

    async fn ext_index_of(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        key: MountNameOwned,
    ) -> RpcResult<Option<UNib32>> {
        Ready(self.ext.index_of(key.0.as_str()).map(UNib32))
    }

    async fn get_ext_key(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<MountNameOwned, CommonError<'_>> {
        match self.ext.name_of(index_chain[0].get().0).map(MaxLen::new) {
            Some(Ok(name)) => Value(MountNameOwned(name)),
            // unmounted since the index check
            _ => GetError(CommonError::WrongState {
                reason: Detail::text("unmounted"),
            }),
        }
    }

    /// Settings and send state of observed properties, for `Observe` requests and
    /// `poll_properties`.
    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }
}

impl WireWeaverAsyncApiBackend for Server {
    type Medium = ();
    type Lock = wire_weaver::NoopRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        ww_niri_api::WW_NIRI_FULL_GID
    }
}

impl WireWeaverSharedApiBackend for Server {
    async fn process_exclusive_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn is_shared(data: &[u8]) -> bool {
        Self::is_shared(data)
    }

    fn reply_room(data: &[u8], limit: usize) -> usize {
        Self::reply_room(data, limit)
    }

    async fn process_shared_bytes<'a>(
        &self,
        origin: &CallContext,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_shared_from(origin, data, scratch, out, medium)
            .await
    }
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        ww_niri_api :: WwNiri for super::Server,
        server = true, no_alloc = false, use_async = true,
        introspect = "with_docs",
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

/// The wire answer for a missing default sink or a failed audio command.
fn audio_unavailable(reason: &'static str) -> CommonError<'static> {
    CommonError::WrongState {
        reason: Detail::text(reason),
    }
}

/// The audio errors carry only their class on the wire: the detail is logged here.
fn audio_set(res: Result<(), super::audio::AudioError>) -> SetResult<CommonError<'static>> {
    match res {
        Ok(()) => SetResult::Set,
        Err(err) => {
            debug!("ww: error setting audio: {err}");
            SetResult::SetError(match err {
                super::audio::AudioError::NoSink => audio_unavailable("no default sink"),
                super::audio::AudioError::Closed => audio_unavailable("audio server gone"),
                super::audio::AudioError::Io(_) => CommonError::Fault { code: 0 },
                super::audio::AudioError::Server(_) => CommonError::Refused {
                    reason: Detail::text("audio server refused the command"),
                },
            })
        }
    }
}

/// The state of a player that plays nothing.
fn stopped() -> ww_niri_api::PlaybackStateOwned {
    ww_niri_api::PlaybackStateOwned {
        status: ww_niri_api::PlaybackStatus::Stopped,
        title: None,
        artist: None,
        length: None,
        position: exact_units::Fixed::new(0),
        rate: exact_units::Fixed::new(1000),
        can_seek: false,
        can_pause: false,
    }
}
