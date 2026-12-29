//! A channel list over a full-screen player: its window gets the keys and the player goes on
//! undisturbed; keys claimed over the API reach their claimer while the player has the focus.

use std::time::{Duration, Instant};

use async_channel::Receiver;
use niri_config::Config;
use smithay::backend::input::{InputEvent, InputTime, KeyState};
use wayland_client::protocol::wl_surface::WlSurface;
use ww_niri_api::{ClaimOverOwned, EventOwned, InputErrorOwned, KeyClaimOwned};

use super::client::ClientId;
use super::test_input_backend::{TestInputBackend, TestKeyboardKeyEvent};
use super::*;
use crate::ww::{keys, WwHost};

/// The rule docs/ww/Keys.md gives for a window over the player.
const LIST_RULE: &str = r##"
window-rule {
    match app-id="^list$"
    open-floating true
    open-fullscreen false
    open-focused false
    default-column-width { proportion 1.0; }
    default-window-height { proportion 1.0; }
    default-floating-position x=0 y=0 relative-to="top-left"
    focus-ring { off; }
    border { off; }
    shadow { off; }
}
binds {
    F1 { close-window; }
}
"##;

struct Tv {
    f: Fixture,
    player: ClientId,
    player_surface: WlSurface,
}

impl Tv {
    /// A TV whose player is full screen.
    fn new() -> Self {
        let mut f = Fixture::with_config(Config::parse_mem(LIST_RULE).unwrap());
        f.add_output(1, (1920, 1080));
        let (player, player_surface) = open(&mut f, "mpv", true);
        let mut tv = Self {
            f,
            player,
            player_surface,
        };
        assert_eq!(tv.focused(), Some("mpv".to_owned()));
        tv.player_configures();
        tv.player_keys();
        tv
    }

    /// Opens the list's window.
    fn open_list(&mut self) -> (ClientId, WlSurface) {
        open(&mut self.f, "list", false)
    }

    fn window_id(&mut self, app_id: &str) -> u64 {
        let windows = self.f.niri_state().windows();
        let window = windows.iter().find(|w| w.app_id.as_deref() == Some(app_id));
        window.unwrap().id.0
    }

    fn focused(&mut self) -> Option<String> {
        let windows = self.f.niri_state().windows();
        windows.into_iter().find(|w| w.focused)?.app_id
    }

    fn show(&mut self, app_id: &str) {
        let id = self.window_id(app_id);
        assert!(self.f.niri_state().show_window(id, None, None));
        self.settle();
    }

    fn hide(&mut self, app_id: &str) {
        let id = self.window_id(app_id);
        assert!(self.f.niri_state().hide_window(id));
        self.settle();
    }

    /// Everything niri has to say reaches the player.
    fn settle(&mut self) {
        self.f.double_roundtrip(self.player);
    }

    fn key(&mut self, name: &str, state: KeyState) {
        let niri = self.f.niri_state();
        let keyboard = niri.niri.seat.get_keyboard().unwrap();
        let code = keyboard.with_xkb_state(niri, |xkb| {
            let xkb = xkb.xkb().lock().unwrap();
            // SAFETY: the keymap is used only while the lock is held.
            unsafe { xkb.keymap() }.key_by_name(name).unwrap()
        });
        niri.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(0),
                code,
                state,
                count: 1,
            },
        });
        self.settle();
    }

    fn tap(&mut self, name: &str) {
        self.key(name, KeyState::Pressed);
        self.key(name, KeyState::Released);
    }

    /// What the player was told of its size and state since the last call.
    fn player_configures(&mut self) -> String {
        let window = self.f.client(self.player).window(&self.player_surface);
        window.format_recent_configures()
    }

    /// The keys the player got since the last call: `+` down, `-` up, then the evdev code.
    fn player_keys(&mut self) -> Vec<String> {
        key_events(&mut self.f, self.player, &self.player_surface)
    }

    /// Claims for an hour, far past the test.
    fn claim(&mut self, owner: u64, claims: &[(&str, &[&str])]) {
        self.claim_for(owner, claims, Duration::from_secs(3600));
    }

    fn claim_for(&mut self, owner: u64, claims: &[(&str, &[&str])], lasts: Duration) {
        let claims = keys::resolve(claims.iter().copied().map(claim).collect()).unwrap();
        let now = Instant::now();
        let all = self.f.niri_state().key_claims();
        all.set(owner, claims, now + lasts, now);
    }

    fn listen(&mut self, owner: u64) -> Receiver<EventOwned> {
        self.f.niri().ww.services().hub.subscribe(owner)
    }
}

/// `key` over the windows of `apps`, or over anything when there are none.
fn claim((key, apps): (&str, &[&str])) -> KeyClaimOwned {
    let over = if apps.is_empty() {
        ClaimOverOwned::Anything
    } else {
        ClaimOverOwned::Apps(apps.iter().map(|app| (*app).to_owned()).collect())
    };
    KeyClaimOwned {
        key: key.to_owned(),
        over,
    }
}

fn open(f: &mut Fixture, app_id: &str, fullscreen: bool) -> (ClientId, WlSurface) {
    let id = f.add_client();
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.xdg_toplevel.set_app_id(app_id.to_owned());
    if fullscreen {
        window.set_fullscreen(None);
    }
    window.commit();
    f.roundtrip(id);
    let window = f.client(id).window(&surface);
    let (w, h) = window.configures_received.last().unwrap().1.size;
    assert_eq!((w, h), (1920, 1080), "{app_id} fills the screen");
    window.attach_new_buffer();
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);
    (id, surface)
}

fn key_events(f: &mut Fixture, id: ClientId, surface: &WlSurface) -> Vec<String> {
    use wayland_client::protocol::wl_keyboard::KeyState;

    use super::client::KeyboardEvent;

    let events = f.client(id).state.recent_keyboard_events(surface);
    events
        .filter_map(|event| match event {
            KeyboardEvent::Key { key, state } => Some(match state {
                KeyState::Pressed => format!("+{key}"),
                _ => format!("-{key}"),
            }),
            _ => None,
        })
        .collect()
}

/// The claimed keys heard since the last call: `+` down, `-` up.
fn heard(events: &Receiver<EventOwned>) -> Vec<String> {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|event| match event {
            EventOwned::ClaimedKey { key, pressed } => {
                Some(format!("{}{key}", if pressed { '+' } else { '-' }))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_list_over_the_player_gets_the_keys_and_the_player_keeps_its_size() {
    let mut tv = Tv::new();
    let (list, surface) = tv.open_list();
    assert_eq!(
        tv.focused(),
        Some("mpv".to_owned()),
        "a list that starts takes nothing from the player"
    );
    tv.hide("list");
    tv.tap("UP");
    assert_eq!(tv.player_keys(), ["+103", "-103"]);
    assert_eq!(tv.player_configures(), "", "nothing changed for the player");

    tv.show("list");
    assert_eq!(tv.focused(), Some("list".to_owned()));
    // The list's process has not run since: its last picture is there at once.
    assert!(
        tv.f.niri()
            .layout
            .active_workspace()
            .unwrap()
            .is_floating_visible(),
        "the list is drawn over the player"
    );
    for key in ["UP", "RTRN", "ESC"] {
        tv.tap(key);
    }
    tv.f.double_roundtrip(list);
    assert_eq!(
        key_events(&mut tv.f, list, &surface),
        ["+103", "-103", "+28", "-28", "+1", "-1"]
    );
    assert_eq!(tv.player_keys(), Vec::<String>::new());
    assert_eq!(
        tv.player_configures(),
        "size: 1920 × 1080, bounds: 1888 × 1048, states: [Fullscreen]",
        "the player only loses the focus"
    );

    tv.hide("list");
    assert_eq!(tv.focused(), Some("mpv".to_owned()));
    tv.tap("UP");
    assert_eq!(tv.player_keys(), ["+103", "-103"]);
    assert_eq!(
        tv.player_configures(),
        "size: 1920 × 1080, bounds: 1888 × 1048, states: [Fullscreen, Activated]"
    );
}

#[test]
fn the_player_gets_the_keys_back_when_the_list_closes_or_dies() {
    for dies in [false, true] {
        let mut tv = Tv::new();
        let (list, surface) = tv.open_list();
        tv.show("list");
        assert_eq!(tv.focused(), Some("list".to_owned()));
        if dies {
            tv.f.kill_client(list);
        } else {
            let window = tv.f.client(list).window(&surface);
            window.attach_null();
            window.commit();
            tv.f.double_roundtrip(list);
        }
        // Until niri has noticed.
        while tv.focused() != Some("mpv".to_owned()) {
            tv.f.dispatch();
            tv.settle();
        }
        tv.tap("UP");
        assert_eq!(tv.player_keys(), ["+103", "-103"], "dies: {dies}");
    }
}

#[test]
fn a_claimed_key_reaches_its_claimer_and_not_the_player() {
    let mut tv = Tv::new();
    let events = tv.listen(1);
    tv.claim(1, &[("Up", &["mpv"]), ("Menu", &[]), ("F1", &[])]);

    tv.tap("UP");
    tv.tap("COMP");
    assert_eq!(heard(&events), ["+Up", "-Up", "+Menu", "-Menu"]);
    assert_eq!(tv.player_keys(), Vec::<String>::new());
    // A key nobody claimed, and a claimed one with a modifier, are the player's.
    tv.tap("DOWN");
    tv.key("LCTL", KeyState::Pressed);
    tv.tap("UP");
    tv.key("LCTL", KeyState::Released);
    assert_eq!(
        tv.player_keys(),
        ["+108", "-108", "+29", "+103", "-103", "-29"]
    );
    // A claim comes before a configured bind, which would close the window.
    tv.tap("FK01");
    assert_eq!(heard(&events), ["+F1", "-F1"]);
    let window = tv.f.client(tv.player).window(&tv.player_surface);
    assert!(!window.close_requested);
    assert_eq!(tv.player_configures(), "", "the player noticed nothing");

    // A page keeps the arrows; the key claimed over anything still comes.
    let (page, surface) = open(&mut tv.f, "firefox", true);
    tv.show("firefox");
    assert_eq!(tv.focused(), Some("firefox".to_owned()));
    tv.tap("UP");
    tv.tap("COMP");
    tv.f.double_roundtrip(page);
    assert_eq!(key_events(&mut tv.f, page, &surface), ["+103", "-103"]);
    assert_eq!(heard(&events), ["+Menu", "-Menu"]);
}

#[test]
fn a_claimer_that_is_gone_or_deaf_leaves_the_keys_to_the_player() {
    let mut tv = Tv::new();
    // It never opened its events stream.
    tv.claim(1, &[("Up", &[])]);
    tv.tap("UP");
    assert_eq!(tv.player_keys(), ["+103", "-103"]);

    // The last to come gets the key, whoever renews; the one before takes over when it ends.
    let first = tv.listen(1);
    let second = tv.listen(2);
    tv.claim(2, &[("Up", &[])]);
    tv.claim(1, &[("Up", &[])]);
    tv.key("UP", KeyState::Pressed);
    assert_eq!(heard(&second), ["+Up"]);
    tv.f.niri_state().key_claims().drop_owned_by(2);
    tv.key("UP", KeyState::Released);
    assert_eq!(
        tv.player_keys(),
        Vec::<String>::new(),
        "no release without its press"
    );
    tv.tap("UP");
    assert_eq!(heard(&first), ["+Up", "-Up"]);

    // It hangs: once its queue is full, the keys are the player's again.
    let mut taps = 0;
    while tv.player_keys().is_empty() {
        tv.tap("UP");
        taps += 1;
        assert!(taps < 1000, "a hung claimer keeps the key");
    }
    drop(first);

    // It hangs with room in its queue: the claims end when nothing renews them.
    let third = tv.listen(3);
    tv.claim(3, &[("Up", &[])]);
    tv.tap("UP");
    assert_eq!(heard(&third), ["+Up", "-Up"]);
    tv.claim_for(3, &[("Up", &[])], Duration::ZERO);
    tv.tap("UP");
    assert_eq!(tv.player_keys(), ["+103", "-103"]);
    assert_eq!(heard(&third), Vec::<String>::new());
}

#[test]
fn niri_and_the_modifiers_keep_their_keys() {
    for (key, want) in [
        ("Nope", InputErrorOwned::UnknownKey("Nope".to_owned())),
        ("Shift_L", InputErrorOwned::BadArgument),
        ("super", InputErrorOwned::BadArgument),
        ("XF86Switch_VT_2", InputErrorOwned::BadArgument),
        ("XF86PowerOff", InputErrorOwned::BadArgument),
    ] {
        assert_eq!(keys::resolve(vec![claim((key, &[]))]), Err(want), "{key}");
    }
}

/// A box whose power key switches the outputs by a bind: the press itself leaves dark ones dark,
/// so that the bind sees them as they were. Every other key lights them.
#[test]
fn a_bound_power_key_leaves_dark_outputs_to_its_bind() {
    let lit_after = |config: &str, key: &str| {
        let mut f = Fixture::with_config(Config::parse_mem(config).unwrap());
        f.add_output(1, (1920, 1080));
        let (player, player_surface) = open(&mut f, "mpv", true);
        let mut tv = Tv {
            f,
            player,
            player_surface,
        };
        tv.f.niri_state().set_lit(false);
        tv.key(key, KeyState::Pressed);
        let light = tv.f.niri_state().light();
        assert!(!light.since_start, "somebody switched them");
        light.lit
    };
    let bound =
        "input {\n disable-power-key-handling\n}\nbinds {\n XF86PowerOff { focus-column-left; }\n}";
    let unbound = "input {\n disable-power-key-handling\n}";
    assert!(!lit_after(bound, "POWR"));
    assert!(lit_after(bound, "AC01"));
    assert!(lit_after(unbound, "POWR"));
}

#[test]
fn the_observers_hear_each_change_of_the_light_once() {
    let mut f = Fixture::new();
    let light = f.niri_state().light();
    assert_eq!((light.lit, light.since_start), (true, true));
    let marks = f.niri().ww.services().hub.subscribe_marks();
    let changes = |f: &mut Fixture| {
        f.niri_state().refresh_and_flush_clients();
        std::iter::from_fn(|| marks.try_recv().ok())
            .filter(|mark| matches!(mark, crate::ww::hub::Mark::Light))
            .count()
    };
    changes(&mut f);
    assert_eq!(changes(&mut f), 0);
    f.niri_state().set_lit(false);
    assert_eq!(changes(&mut f), 1);
    f.niri_state().set_lit(false);
    assert_eq!(changes(&mut f), 0, "dark already");
    f.niri_state().set_lit(true);
    assert_eq!(changes(&mut f), 1);
}
