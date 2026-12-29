//! WireWeaver control API of ww_niri, a niri fork for a TV box: windows and outputs, launching
//! apps, browser slots, media players (MPRIS), audio, and pointer and keyboard input, with changes
//! pushed to the client.
//!
//! The server lives in ww_niri (`src/ww/`) and is reached over WebSocket at `ws://HOST:7590/ww`.
//! Clients generate theirs with `ww_codegen!(ww_niri_api::WwNiri for ..., client = "std_client")`.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::prefix::{Centi, Milli, One};
use ww_si::units::{Hertz, Ratio};
use ww_si::{Fixed, Micros, Millis, Range};

ww_si::unit! {
    /// A screen pixel, a counted base of its own.
    pub struct Pixel = "px", base;
}

#[ww_api_root]
pub trait WwNiri {
    /// niri version, ww_niri version, hostname.
    #[effect(read)]
    fn info() -> Info<'i>;

    ww_impl!(windows: Windows);
    ww_impl!(outputs: Outputs);
    ww_impl!(apps: Apps);
    /// The browser slots, 0..count with the count from `browsers` in ww.kdl.
    ww_impl!(browsers[]: Browser);
    ww_impl!(media: Media);
    ww_impl!(audio: Audio);
    /// Pointer and keyboard, injected through kernel uinput devices as real devices.
    ww_impl!(input: Input);
    /// Items each client puts above the windows: covers, texts, a clock, notices, meters.
    ww_impl!(overlay: Overlay);

    /// Windows, outputs, browsers and players coming and going, in order. After
    /// [Event::Resync] the client lists again.
    stream!(events: Event<'i>);

    /// Other local programs' APIs, by name, as `mount` lines of ww.kdl name them: each slot's
    /// `presence` says whether its program is up, its `api` is that program's own API.
    mounts!(ext);
}

#[ww_trait]
#[effect(edit)]
pub trait Windows {
    #[effect(read)]
    fn list() -> RefVec<'i, Window<'i>>;

    /// Brings the window on screen: switches to its workspace and output, scrolls to its column
    /// and focuses it. `transition: None` uses niri's configured animations; `fullscreen` sets
    /// fullscreen on the way when given. A hidden window ([Windows::hide]) comes back on the
    /// active workspace of the focused output, with the size and fullscreen it had.
    fn show(
        id: WindowId,
        transition: Option<Transition>,
        fullscreen: Option<bool>,
    ) -> Result<(), WindowError>;

    /// Keyboard focus only, as niri's `focus-window`.
    fn focus(id: WindowId) -> Result<(), WindowError>;

    /// Asks the app to close the window; the app may refuse or ask first.
    #[effect(destructive)]
    fn close(id: WindowId) -> Result<(), WindowError>;

    fn set_fullscreen(id: WindowId, on: bool) -> Result<(), WindowError>;

    /// Hides the window: it leaves its workspace and keeps running, mapped, but niri never
    /// draws or focuses it, in no workspace, overview or switch, until [Windows::show]. Listed
    /// with `hidden` set and no workspace or output; `focus` and `set_fullscreen` leave it
    /// hidden. Hiding a hidden window changes nothing.
    fn hide(id: WindowId) -> Result<(), WindowError>;
}

#[ww_trait]
#[effect(read)]
pub trait Outputs {
    fn list() -> RefVec<'i, Output<'i>>;

    /// Whether the outputs are lit: they go dark together by [Outputs::set_lit] or niri's
    /// `power-off-monitors`, stay in [Outputs::list], and nothing is drawn meanwhile. Observers
    /// hear every change, whoever made it.
    ///
    /// Any key, click, touch or pointer movement lights dark outputs, as `power-on-monitors`
    /// does. Only a power key with a bind of its own does not: that bind decides.
    #[since = "w1.2"]
    property!(ro+observe light: Light);

    /// Lights every output, or makes them dark. Outputs already so stay as they are.
    #[effect(edit)]
    #[since = "w1.2"]
    fn set_lit(lit: bool);
}

#[ww_trait]
pub trait Apps {
    /// Runs `argv` as the compositor's user, as niri's `spawn` does: no shell, `argv[0]` looked
    /// up in PATH. Any command is allowed.
    #[effect(job)]
    fn launch(argv: RefVec<'i, &'i str>) -> Result<Launched, LaunchError<'i>>;
}

/// One Firefox slot with its own persistent profile: `start`, then `open` as often as wanted,
/// then `stop`.
#[ww_trait]
#[effect(edit)]
pub trait Browser {
    /// Launches the slot's Firefox (kiosk, its profile, `about:blank`) and returns when it can be
    /// driven.
    #[effect(job)]
    fn start(#[default = true] fullscreen: bool) -> Result<(), BrowserError<'i>>;

    /// Loads `url` (http or https) in the slot's tab and returns when the navigation is
    /// committed.
    #[effect(outbound)]
    fn open(url: &'i str) -> Result<(), BrowserError<'i>>;

    /// Ends the slot's Firefox; its profile stays.
    fn stop() -> Result<(), BrowserError<'i>>;

    /// Shows the slot's window, as [Windows::show].
    fn show(
        transition: Option<Transition>,
        fullscreen: Option<bool>,
    ) -> Result<(), BrowserError<'i>>;

    /// Phase, URL, window and current player of the slot.
    property!(ro+observe state: BrowserState<'i>);

    /// Playback of the slot's current player, the MPRIS player of its Firefox process.
    ww_impl!(playback: Playback);
}

#[ww_trait]
#[effect(read)]
pub trait Media {
    /// Every MPRIS player on the session bus, whoever started it; indexed by [PlayerId].
    ww_impl!(players[]: Player);

    fn list() -> RefVec<'i, PlayerInfo<'i>>;
}

#[ww_trait]
pub trait Player {
    /// Where the player comes from: a browser slot, or a window or app.
    property!(ro source: PlayerSource<'i>);

    ww_impl!(playback: Playback);
}

/// Shared by `browsers[i].playback` and `media.players[j].playback`.
#[ww_trait]
#[effect(edit)]
pub trait Playback {
    /// Status, track, position and capabilities.
    property!(ro+observe state: PlaybackState<'i>);

    fn play() -> Result<(), MediaError<'i>>;
    fn pause() -> Result<(), MediaError<'i>>;
    fn play_pause() -> Result<(), MediaError<'i>>;
    fn stop() -> Result<(), MediaError<'i>>;
    fn next() -> Result<(), MediaError<'i>>;
    fn previous() -> Result<(), MediaError<'i>>;

    /// Relative, MPRIS `Seek`; negative goes back.
    fn seek(by: Micros<i64>) -> Result<(), MediaError<'i>>;

    /// Absolute, MPRIS `SetPosition` on the current track.
    fn set_position(at: Micros<u64>) -> Result<(), MediaError<'i>>;
}

#[ww_trait]
#[effect(edit)]
pub trait Audio {
    /// The default sink's volume, up to 150 %.
    property!(rw+observe volume: Volume);

    property!(rw+observe muted: bool);

    /// The default sink, to show where the sound goes.
    property!(ro+observe sink: Sink<'i>);
}

/// Volume in percent, 0 to 150.
pub type Volume = Fixed<Ratio, Centi, u16, Range<0, 150>>;

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct Info<'i> {
    pub niri_version: &'i str,
    pub ww_niri_version: &'i str,
    pub hostname: &'i str,
}

/// niri's window id, the same as in `niri msg windows`.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash)
)]
pub struct WindowId(pub u64);

/// niri's workspace id.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash)
)]
pub struct WorkspaceId(pub u64);

/// The index of `browsers[]`.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash)
)]
pub struct BrowserSlot(pub u8);

/// The index of `media.players[]`: given when an MPRIS name appears, never reused while the
/// compositor runs.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash)
)]
pub struct PlayerId(pub u32);

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct Window<'i> {
    pub id: WindowId,
    pub app_id: Option<&'i str>,
    pub title: Option<&'i str>,
    pub pid: Option<u32>,
    pub workspace: Option<WorkspaceId>,
    pub output: Option<&'i str>,
    pub focused: bool,
    pub fullscreen: bool,
    /// Set when the window is a browser slot's Firefox.
    pub browser: Option<BrowserSlot>,
    /// Hidden by [Windows::hide]: never drawn or focused until [Windows::show].
    pub hidden: bool,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct Output<'i> {
    /// Connector name, like `HDMI-A-1`.
    pub name: &'i str,
    pub make: &'i str,
    pub model: &'i str,
    pub width: Fixed<Pixel, One, u16>,
    pub height: Fixed<Pixel, One, u16>,
    pub refresh: Fixed<Hertz, Milli, u32>,
    pub scale: Fixed<Ratio, Centi, u16>,
    pub focused: bool,
}

/// Whether the outputs are lit, from [Outputs::light].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq)
)]
pub struct Light {
    pub lit: bool,
    /// Nobody switched them since the compositor started: it lights them at its start, so a client
    /// that had them dark can tell a restart from a person who lit them.
    pub since_start: bool,
}

#[ww_trait]
pub trait Input {
    ww_impl!(pointer: Pointer);
    ww_impl!(keyboard: Keyboard);
}

#[ww_trait]
#[effect(edit)]
pub trait Pointer {
    /// Where the pointer is, and the window under it with the point in its own coordinates.
    /// Observers hear when either changes, whatever moved the pointer or the window.
    property!(ro+observe position: PointerPosition);

    /// Moves the pointer there.
    fn move_to(to: Point) -> Result<(), InputError<'i>>;

    /// Moves the pointer by a distance from where it is, as a mouse does: past the edge of the
    /// outputs it stops at the edge of the one it was on.
    fn move_by(dx: Px, dy: Px) -> Result<(), InputError<'i>>;

    /// Moves the pointer as [Pointer::move_by] does, without a reply: for a touchpad over UDP,
    /// where a lost move must not hold the later ones up. Each write carries the running totals
    /// of the sender's moves, so a lost write loses no distance: the next one brings it. The
    /// pointer moves by the change since the last write applied; a session's first write only
    /// sets where its totals start.
    sink!(motion: Totals<Delta>);

    /// Presses and releases `button` `count` times (2 is a double click, at most 3), at `at` when
    /// given, else where the pointer is, with `modifiers` held around the clicks.
    fn click(
        at: Option<Point>,
        button: Button,
        count: u8,
        modifiers: Modifiers,
    ) -> Result<(), InputError<'i>>;

    /// Holds a button down until [Pointer::release], the connection ends, or `hold` passes
    /// without another `press` of it (`None`: 10 s; 0 is a `BadArgument`).
    fn press(button: Button, hold: Option<Millis<u16>>) -> Result<(), InputError<'i>>;
    fn release(button: Button) -> Result<(), InputError<'i>>;

    /// Presses at `from`, moves to `to` in steps over `duration`, releases there.
    fn drag(
        from: Point,
        to: Point,
        button: Button,
        duration: Millis<u16>,
    ) -> Result<(), InputError<'i>>;

    /// Turns the wheel by `dx` and `dy` in v120 units, positive down and right: 120 is one
    /// notch, less scrolls smoothly. At `at` when given, with `modifiers` held around it, so
    /// ctrl and scroll zoom as a pinch does.
    fn scroll(
        at: Option<Point>,
        dx: i16,
        dy: i16,
        modifiers: Modifiers,
    ) -> Result<(), InputError<'i>>;
}

/// One layer above the windows where each connection owns its items (docs/ww/Overlay.md).
#[ww_trait]
#[effect(edit)]
pub trait Overlay {
    /// Puts up this connection's item `key`, or changes it: content, place, priority and end.
    /// The same key of another connection is another item. Answers the item's id, kept by a
    /// change. The item lifts at the end of `lasts`, on [Overlay::lift], on [Overlay::dismiss]
    /// when dismissible, when its window closes, or when this connection ends; then
    /// [Event::OverlayEnded] says why.
    fn put(key: &'i str, item: Item<'i>) -> Result<ItemId, OverlayError>;

    /// Lifts this connection's item `key`.
    fn lift(key: &'i str) -> Result<(), OverlayError>;

    /// Lifts an item put up as `dismissible`, whoever owns it: a person's "show it".
    fn dismiss(id: ItemId) -> Result<(), OverlayError>;

    /// Every item, front to back, with `own` set on this connection's and `hidden` on those
    /// [Overlay::show_only] hides.
    #[effect(read)]
    fn list() -> RefVec<'i, ItemInfo<'i>>;

    /// Which items are drawn, for every connection: `None` draws all, a filter only the items
    /// it matches. Hidden items keep their lifetime, mute and end events.
    property!(rw+observe show_only: Option<ShowOnly<'i>>, OverlayError);
}

#[ww_trait]
#[effect(edit)]
pub trait Keyboard {
    /// Types the text with key presses of the configured keymap; nothing is typed when a
    /// character is on no key. A character the active layout lacks is typed on another layout
    /// of the keymap (`us,ru` types Cyrillic): niri switches to it for those keys and back after.
    fn type_text(text: &'i str) -> Result<(), InputError<'i>>;

    /// A key or a combination, pressed in order and released in reverse: `Return`, `ctrl+l`,
    /// `Ctrl+Shift+Tab`. The last part is an xkb keysym name, the others the modifiers ctrl,
    /// shift, alt and super in any case.
    fn press_keys(combo: &'i str) -> Result<(), InputError<'i>>;

    /// Holds a key (a keysym name or a modifier) down until [Keyboard::key_up], the connection
    /// ends, or `hold` passes without another `key_down` of it (`None`: 10 s; 0 is a
    /// `BadArgument`). Media and remote keys are keysyms too: `XF86AudioPlay`, `XF86Back`.
    fn key_down(key: &'i str, hold: Option<Millis<u16>>) -> Result<(), InputError<'i>>;
    fn key_up(key: &'i str) -> Result<(), InputError<'i>>;

    /// Asks for keys pressed on the TV: each press and release of a claimed key comes to this
    /// connection as [Event::ClaimedKey] and not to the focused window, whoever pressed it, a
    /// remote, a keyboard or [Keyboard::press_keys]. The claims replace this connection's
    /// earlier ones; none lets go of all. They end after `lasts`, up to [CLAIMS_LAST_MAX], unless
    /// a call renews them, so a client that hangs loses them.
    ///
    /// Of several connections that claim a key, the one that came last gets it; a renewal keeps
    /// its place. A key goes to the window as before when its claims end, when the claimer's
    /// connection ends, while it has no [WwNiri::events] stream open, and while it is too far
    /// behind to take the event. A claim
    /// acts only on a key pressed without Ctrl, Shift, Alt or Super, never on the lock screen or
    /// in niri's own dialogs, and before niri's configured binds.
    ///
    /// `UnknownKey` for a name that is no keysym; `BadArgument` for claims past the limits, a
    /// modifier, or a key niri keeps for itself (switching the VT, power off).
    #[since = "w1.1"]
    fn claim_keys(
        claims: RefVec<'i, KeyClaim<'i>>,
        lasts: Millis<u32>,
    ) -> Result<(), InputError<'i>>;

    /// Every connection's claims, those that get a key first at the front.
    #[effect(read)]
    #[since = "w1.1"]
    fn claimed_keys() -> RefVec<'i, KeyClaimInfo<'i>>;
}

/// A key asked for with [Keyboard::claim_keys].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct KeyClaim<'i> {
    /// An xkb keysym name: `Up`, `Return`, `XF86Back`, `5`.
    pub key: &'i str,
    pub over: ClaimOver<'i>,
}

/// What has the keyboard focus while a [KeyClaim] acts.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum ClaimOver<'i> {
    /// Anything: for a key no app needs.
    Anything,
    /// A window with one of these app ids, or nothing: other apps keep the key.
    Apps(RefVec<'i, &'i str>),
}

/// A claim as [Keyboard::claimed_keys] shows it.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct KeyClaimInfo<'i> {
    pub claim: KeyClaim<'i>,
    /// This connection made it.
    pub own: bool,
}

/// Longest `lasts` of [Keyboard::claim_keys].
pub const CLAIMS_LAST_MAX: core::time::Duration = core::time::Duration::from_secs(60);
/// Most claims of one connection.
pub const KEY_CLAIMS_MAX: usize = 64;
/// Most app ids in a [ClaimOver::Apps].
pub const CLAIM_APPS_MAX: usize = 16;
/// Longest key name or app id of a [KeyClaim], in bytes.
pub const CLAIM_NAME_LEN_MAX: usize = 128;

#[cfg(feature = "std")]
impl KeyClaimOwned {
    /// Checks a connection's claims against the limits; answers how long they last. Whether a
    /// name is a key is the compositor's to say.
    ///
    /// # Errors
    ///
    /// `BadArgument` for a `lasts` of 0 or past [CLAIMS_LAST_MAX], more than [KEY_CLAIMS_MAX]
    /// claims, an empty or long name, no app id or more than [CLAIM_APPS_MAX], or a [ClaimOver]
    /// this side does not know.
    pub fn check_all(
        claims: &[Self],
        lasts: Millis<u32>,
    ) -> Result<core::time::Duration, InputErrorOwned> {
        let lasts = core::time::Duration::from_millis(u64::from(lasts.get()));
        let name_ok = |name: &String| !name.is_empty() && name.len() <= CLAIM_NAME_LEN_MAX;
        let ok = !lasts.is_zero()
            && lasts <= CLAIMS_LAST_MAX
            && claims.len() <= KEY_CLAIMS_MAX
            && claims.iter().all(|claim| {
                name_ok(&claim.key)
                    && match &claim.over {
                        ClaimOverOwned::Anything => true,
                        ClaimOverOwned::Apps(apps) => {
                            (1..=CLAIM_APPS_MAX).contains(&apps.len()) && apps.iter().all(name_ok)
                        }
                        ClaimOverOwned::Unknown(_) => false,
                    }
            });
        if ok {
            Ok(lasts)
        } else {
            Err(InputErrorOwned::BadArgument)
        }
    }
}

/// The card of a cover, centred on its surface, line by line from the top.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct Card<'i> {
    /// The large first line, like "Реклама".
    pub title: &'i str,
    /// The text before the countdown, like "Передача вернётся через": the line ends with the
    /// time left to the item's end as `m:ss`. `None`, or an item without an end: no countdown.
    pub countdown: Option<&'i str>,
    /// A large clock, `HH:MM` in the compositor's local time.
    pub clock: bool,
    /// A small last line, like the channel's name.
    pub footer: Option<&'i str>,
}

/// Longest `owner` of a browser slot, in bytes.
pub const OWNER_LEN_MAX: usize = 64;
/// Longest user agent of a browser slot, in bytes.
pub const USER_AGENT_LEN_MAX: usize = 512;

/// An overlay item's id: given by its first [Overlay::put], never reused while the compositor
/// runs.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)
)]
pub struct ItemId(pub u64);

/// What an overlay item is, where, and for how long.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct Item<'i> {
    pub place: Place<'i>,
    pub content: Content<'i>,
    pub backdrop: Backdrop<'i>,
    /// Higher is drawn on top; equal ones by id, the later on top. By convention 0-63 ambient
    /// (a clock), 64-127 notices, 128-191 covers, 192-255 status of what plays.
    pub priority: u8,
    /// 1 ms to 15 min. `None`: until lifted, dismissed or the connection ends.
    pub lasts: Option<Millis<u32>>,
    /// The default sink is muted while the item is up; when the last muting item lifts, the
    /// sink gets back the mute it had before the first.
    pub mute: bool,
    /// Any connection may [Overlay::dismiss] it.
    pub dismissible: bool,
    /// The owner hears [Event::OverlayShown] for the first frame that draws this put.
    pub report_shown: bool,
}

/// A surface and where on it.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct Place<'i> {
    pub on: Surface<'i>,
    pub at: At,
}

/// What an overlay item is drawn on.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Surface<'i> {
    /// The window: the item moves, scales and hides with it.
    Window(WindowId),
    /// The window of a browser slot, found at each [Overlay::put].
    Slot(BrowserSlot),
    /// An output by connector name; `None` is the focused one.
    Output(Option<&'i str>),
}

/// Where on its surface an item sits.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum At {
    /// The whole surface, the content centred on it.
    Fill,
    /// The item's point named `anchor` at the surface's same point, moved by `dx` and `dy`;
    /// the item is as large as its content.
    Anchor { anchor: Anchor, dx: Px, dy: Px },
}

/// A corner, the middle of an edge, or the centre.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

/// What an overlay item draws over its backdrop.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Content<'i> {
    /// A cover's card; only at [At::Fill].
    Card(Card<'i>),
    /// Lines of text.
    Text { text: &'i str, size: TextSize },
    /// `HH:MM` in the compositor's local time.
    Clock { size: TextSize },
    /// A bold title and a smaller body.
    Notice {
        title: &'i str,
        body: Option<&'i str>,
    },
    /// A bold title, a smaller detail and the time since the item's first put as `m:ss`,
    /// counting up once a second. A put of the same key keeps the start.
    Progress {
        title: &'i str,
        detail: Option<&'i str>,
    },
    /// A label, then a bar of [METER_BLOCKS] blocks filled to `percent` with the percent after
    /// it; past 100 % the bar stays full.
    Meter { label: &'i str, percent: u16 },
}

/// A text's size, laid out for a surface 1080 px high and scaled to the real one.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum TextSize {
    Small,
    Medium,
    Large,
}

/// What an item has under its content: a box around an anchored item's content, the whole
/// surface at [At::Fill]. From the bottom: the fill, the blur, the dim. At [At::Fill] on a window
/// with `blur`, the window is not drawn, only its blurred copy under the fill, and its popups are
/// hidden.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, Default, PartialEq, Eq))]
pub struct Backdrop<'i> {
    /// Passes of the blur, 0 (none) to [BLUR_MAX].
    pub blur: u8,
    /// Percent of a warm dark over the blur, 0 to 100.
    pub dim: u8,
    /// What the box is filled with under the blur and the dim.
    pub fill: Fill<'i>,
}

/// An item's fill under its blur and dim.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Fill<'i> {
    /// Nothing: what is under the box shows, as the blur and dim leave it.
    None,
    /// A colour, its alpha 0 (clear) to 255 (opaque).
    Color(Rgba),
    /// An image by its file name in ww_niri's backgrounds folder, scaled to cover the box and
    /// cut to it. Images are never sent over the API.
    Image(&'i str),
}

#[expect(
    clippy::derivable_impls,
    reason = "derive_shrink_wrap does not pass #[default] on to the variant"
)]
impl Default for Fill<'_> {
    fn default() -> Self {
        Self::None
    }
}

#[cfg(feature = "std")]
#[expect(
    clippy::derivable_impls,
    reason = "derive_shrink_wrap does not pass #[default] on to the variant"
)]
impl Default for FillOwned {
    fn default() -> Self {
        Self::None
    }
}

/// A colour with its alpha, 8 bits each, not premultiplied.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, Default, PartialEq, Eq)
)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// Which items [Overlay::show_only] draws: those matching any of its parts.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, Default, PartialEq, Eq))]
pub struct ShowOnly<'i> {
    /// Items whose priority is in one of these bands.
    pub bands: RefVec<'i, Band>,
    /// Items whose owner's key is one of these, whoever the owner is.
    pub keys: RefVec<'i, &'i str>,
    /// Items by id.
    pub ids: RefVec<'i, ItemId>,
}

/// Priorities from `lowest` to `highest`, both included.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq)
)]
pub struct Band {
    pub lowest: u8,
    pub highest: u8,
}

/// An item as [Overlay::list] shows it.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct ItemInfo<'i> {
    pub id: ItemId,
    /// The owner's key.
    pub key: &'i str,
    /// This connection owns it.
    pub own: bool,
    /// [Overlay::show_only] hides it: it is up, not drawn.
    pub hidden: bool,
    pub item: Item<'i>,
}

/// Why an overlay item lifted.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum ItemEnd {
    /// Its `lasts` passed.
    Deadline,
    /// Its owner's [Overlay::lift].
    Lifted,
    /// [Overlay::dismiss].
    Dismissed,
    /// The owner's connection ended.
    Disconnected,
    /// Its window closed.
    TargetGone,
}

/// Longest `lasts` of an overlay item.
pub const ITEM_LASTS_MAX: core::time::Duration = core::time::Duration::from_secs(15 * 60);
/// Longest text of an overlay item, and longest line of a card, in bytes.
pub const ITEM_TEXT_LEN_MAX: usize = 500;
/// Longest key of an overlay item, in bytes.
pub const ITEM_KEY_LEN_MAX: usize = 64;
/// Most passes of a backdrop's blur.
pub const BLUR_MAX: u8 = 4;
/// Most items one connection has up at once.
pub const ITEMS_PER_OWNER_MAX: usize = 16;
/// Most items up at once.
pub const ITEMS_MAX: usize = 128;
/// Blocks of a [Content::Meter]'s bar.
pub const METER_BLOCKS: u16 = 10;
/// Highest percent of a [Content::Meter].
pub const METER_PERCENT_MAX: u16 = 999;
/// Longest image name of a [Fill::Image], in bytes.
pub const IMAGE_NAME_LEN_MAX: usize = 64;
/// Most bands, keys and ids each in a [ShowOnly].
pub const SHOW_ONLY_PARTS_MAX: usize = 16;

#[cfg(feature = "std")]
impl ContentOwned {
    /// The texts it draws; `None` for a content this side does not know.
    fn texts(&self) -> Option<[Option<&str>; 3]> {
        Some(match self {
            Self::Card(card) => [
                Some(card.title.as_str()),
                card.countdown.as_deref(),
                card.footer.as_deref(),
            ],
            Self::Text { text, .. } => [Some(text.as_str()), None, None],
            Self::Clock { .. } => [None; 3],
            Self::Notice {
                title,
                body: detail,
            }
            | Self::Progress { title, detail } => [Some(title.as_str()), detail.as_deref(), None],
            Self::Meter { label, .. } => [Some(label.as_str()), None, None],
            Self::Unknown(_) => return None,
        })
    }
}

#[cfg(feature = "std")]
impl ItemOwned {
    /// Checks the item and its `key` against the limits; answers how long it lasts.
    ///
    /// # Errors
    ///
    /// `BadArgument` for a content, place or fill this side does not know, an empty or long key,
    /// a `lasts` of 0 or past [ITEM_LASTS_MAX], a blur past [BLUR_MAX], a dim past 100, a text
    /// past [ITEM_TEXT_LEN_MAX], a card not at [At::Fill], a meter past [METER_PERCENT_MAX] or an
    /// image name that is not [image_name_ok].
    pub fn check(&self, key: &str) -> Result<Option<core::time::Duration>, OverlayError> {
        let lasts = self
            .lasts
            .map(|l| core::time::Duration::from_millis(u64::from(l.get())));
        // From a newer client: this side can't draw it.
        let Some(texts) = self.content.texts() else {
            return Err(OverlayError::BadArgument);
        };
        let unknown_place = matches!(self.place.on, SurfaceOwned::Unknown(_))
            || matches!(
                self.place.at,
                At::Unknown(_)
                    | At::Anchor {
                        anchor: Anchor::Unknown(_),
                        ..
                    }
            );
        let bad = unknown_place
            || key.is_empty()
            || key.len() > ITEM_KEY_LEN_MAX
            || lasts.is_some_and(|l| l.is_zero() || l > ITEM_LASTS_MAX)
            || self.backdrop.blur > BLUR_MAX
            || self.backdrop.dim > 100
            || texts
                .into_iter()
                .flatten()
                .any(|t| t.len() > ITEM_TEXT_LEN_MAX)
            || (matches!(self.content, ContentOwned::Card(_)) && self.place.at != At::Fill)
            || matches!(self.content, ContentOwned::Meter { percent, .. } if percent > METER_PERCENT_MAX)
            || !self.backdrop.fill.is_ok();
        if bad {
            return Err(OverlayError::BadArgument);
        }
        Ok(lasts)
    }
}

/// Whether `name` may name an image of the backgrounds folder: 1 to [IMAGE_NAME_LEN_MAX] bytes
/// of ASCII letters, digits, `-`, `_` and `.`, not starting with `.`; so never a path.
pub fn image_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= IMAGE_NAME_LEN_MAX
        && !name.starts_with('.')
        && (name.bytes()).all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[cfg(feature = "std")]
impl FillOwned {
    /// Known to this side, and an image named as [image_name_ok] wants.
    fn is_ok(&self) -> bool {
        match self {
            Self::None | Self::Color(_) => true,
            Self::Image(name) => image_name_ok(name),
            Self::Unknown(_) => false,
        }
    }
}

#[cfg(feature = "std")]
impl ShowOnlyOwned {
    /// Checks the filter against [SHOW_ONLY_PARTS_MAX] and [ITEM_KEY_LEN_MAX].
    ///
    /// # Errors
    ///
    /// `BadArgument` for too many parts, a key empty or too long, or a band upside down.
    pub fn check(&self) -> Result<(), OverlayError> {
        let bad = self.bands.len() > SHOW_ONLY_PARTS_MAX
            || self.keys.len() > SHOW_ONLY_PARTS_MAX
            || self.ids.len() > SHOW_ONLY_PARTS_MAX
            || (self.keys.iter()).any(|k| k.is_empty() || k.len() > ITEM_KEY_LEN_MAX)
            || (self.bands.iter()).any(|b| b.lowest > b.highest);
        if bad {
            return Err(OverlayError::BadArgument);
        }
        Ok(())
    }

    /// Whether it draws an item of `priority`, owner's key `key` and id `id`.
    pub fn shows(&self, priority: u8, key: &str, id: ItemId) -> bool {
        (self.bands.iter()).any(|b| (b.lowest..=b.highest).contains(&priority))
            || self.keys.iter().any(|k| k == key)
            || self.ids.contains(&id)
    }
}

/// An eased move, for [Windows::show].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq)
)]
pub struct Transition {
    pub duration: Millis<u16>,
    pub curve: Curve,
}

/// niri's easing curves.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Curve {
    Linear,
    EaseOutQuad,
    EaseOutCubic,
    EaseOutExpo,
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq)
)]
pub struct Launched {
    pub pid: u32,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct BrowserState<'i> {
    pub phase: BrowserPhase,
    /// The tab's current URL.
    pub url: Option<&'i str>,
    /// The window title.
    pub title: Option<&'i str>,
    pub window: Option<WindowId>,
    /// The slot's MPRIS player, while its page plays media.
    pub player: Option<PlayerId>,
    /// The person the slot belongs to, from `owner` of its `browser` line in ww.kdl: their
    /// sign-ins live in its profile.
    pub owner: Option<&'i str>,
}

#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum BrowserPhase {
    Stopped,
    /// Launched; not yet driven or not yet mapped.
    Starting,
    Running,
    Stopping,
}

/// Why a browser slot stopped.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum StopReason {
    /// [Browser::stop], or the slot went away with a smaller count in ww.kdl.
    Stopped,
    /// The process exited by itself, with this code.
    Exited(i32),
    /// The process was killed by this signal.
    Crashed(i32),
    /// The remote-control connection went away while the process lived; it was killed.
    Lost,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum PlayerSource<'i> {
    Browser(BrowserSlot),
    /// The window of the player's process.
    Window {
        id: WindowId,
        app_id: Option<&'i str>,
    },
    /// No window found for its process.
    App {
        pid: Option<u32>,
    },
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct PlayerInfo<'i> {
    pub id: PlayerId,
    /// MPRIS `Identity`, like "Mozilla Firefox".
    pub identity: &'i str,
    pub source: PlayerSource<'i>,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct PlaybackState<'i> {
    pub status: PlaybackStatus,
    pub title: Option<&'i str>,
    pub artist: Option<&'i str>,
    pub length: Option<Micros<u64>>,
    /// Read when the state is sent; with `rate` the client extrapolates between updates.
    pub position: Micros<u64>,
    pub rate: Fixed<Ratio, Milli, u16>,
    pub can_seek: bool,
    pub can_pause: bool,
}

#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum PlaybackStatus {
    Stopped,
    Playing,
    Paused,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct Sink<'i> {
    pub name: &'i str,
    pub description: &'i str,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Event<'i> {
    WindowOpenedOrChanged(Window<'i>),
    WindowClosed(WindowId),
    WindowFocusChanged(Option<WindowId>),
    /// List the outputs again.
    OutputsChanged,
    /// The slot's Firefox is up and can be driven.
    BrowserStarted(BrowserSlot),
    BrowserStopped {
        slot: BrowserSlot,
        reason: StopReason,
    },
    PlayerAppeared(PlayerInfo<'i>),
    PlayerGone(PlayerId),
    /// An overlay item lifted; not sent when a `put` changed it.
    OverlayEnded {
        id: ItemId,
        why: ItemEnd,
    },
    /// The client fell behind and missed events: list everything again.
    Resync,
    /// The first frame that drew an item put with `report_shown`; only its owner hears it.
    OverlayShown {
        id: ItemId,
        /// When the frame reached the screen, on the compositor's `CLOCK_MONOTONIC`.
        at: Micros<u64>,
    },
    /// A key this connection claimed with [Keyboard::claim_keys] went down or came up; only the
    /// claimer hears it. A held key does not repeat.
    #[since = "w1.1"]
    ClaimedKey {
        /// The key's name as claimed.
        key: &'i str,
        pressed: bool,
    },
}

/// Logical pixels, as niri lays the outputs out.
pub type Px = Fixed<Pixel, One, i32>;

/// A point for the pointer.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Point {
    /// niri's global space: the outputs as laid out.
    Global { x: Px, y: Px },
    /// The window's own coordinates: (0, 0) is the top left of what it draws.
    Window { id: WindowId, x: Px, y: Px },
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq)
)]
pub struct WindowPoint {
    pub id: WindowId,
    pub x: Px,
    pub y: Px,
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq)
)]
pub struct PointerPosition {
    pub x: Px,
    pub y: Px,
    /// The window under the pointer, and the point in its coordinates.
    pub window: Option<WindowPoint>,
}

/// A pointer move: how far right and down. [Pointer::motion] carries the running totals of them.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, Default, PartialEq, Eq),
    final_structure
)]
pub struct Delta {
    pub dx: Px,
    pub dy: Px,
}

impl Accumulate for Delta {
    fn accumulate(self, change: Self) -> Self {
        Self {
            dx: self.dx.accumulate(change.dx),
            dy: self.dy.accumulate(change.dy),
        }
    }

    fn since(self, earlier: Self) -> Self {
        Self {
            dx: self.dx.since(earlier.dx),
            dy: self.dy.since(earlier.dy),
        }
    }
}

#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Modifiers held around a click or a scroll.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, Default, PartialEq, Eq)
)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum InputError<'i> {
    NoSuchWindow,
    /// The window is not on screen: another workspace, scrolled out, or the overview is open.
    WindowNotVisible,
    /// The point is on no output.
    OffScreen,
    /// Not a keysym name, or no key of the keymap makes it.
    UnknownKey(&'i str),
    /// A character on no key of any layout of the configured keymap, as a Unicode scalar value.
    NotTypeable(u32),
    /// `button`, `count` or `hold` out of range.
    BadArgument,
    /// The input devices can't be made or written (no access to /dev/uinput).
    Unavailable(&'i str),
}

#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum WindowError {
    NoSuchWindow,
}

#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Copy, Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum OverlayError {
    NoSuchWindow,
    /// No item of this connection by that key, or none by that id.
    NoSuchItem,
    /// [Overlay::dismiss] of an item not put up as dismissible.
    NotDismissible,
    /// The connection has [ITEMS_PER_OWNER_MAX] items up, or the layer [ITEMS_MAX].
    TooMany,
    /// See [ItemOwned::check] and [ShowOnlyOwned::check].
    BadArgument,
    /// A [Fill::Image] the backgrounds folder has no readable PNG image of that name for.
    NoSuchImage,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum LaunchError<'i> {
    EmptyArgv,
    Spawn(&'i str),
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum BrowserError<'i> {
    NotRunning,
    AlreadyRunning,
    UrlNotHttp,
    Spawn(&'i str),
    /// The remote-control protocol answered with an error.
    Bidi(&'i str),
    NoWindow,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum MediaError<'i> {
    /// A browser slot whose page plays nothing.
    NoPlayer,
    /// The player doesn't offer this (MPRIS `CanSeek` and friends).
    NotSupported,
    Bus(&'i str),
}

ww_api::api_error!(WindowError);
ww_api::api_error!(OverlayError);
ww_api::api_error!(LaunchError<'i>);
ww_api::api_error!(BrowserError<'i>);
ww_api::api_error!(MediaError<'i>);
ww_api::api_error!(InputError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(LaunchErrorOwned);
#[cfg(feature = "std")]
ww_api::api_error!(BrowserErrorOwned);
#[cfg(feature = "std")]
ww_api::api_error!(MediaErrorOwned);
#[cfg(feature = "std")]
ww_api::api_error!(InputErrorOwned);

#[cfg(test)]
mod tests {
    use super::{Accumulate, Delta, Px};

    fn delta(dx: i32, dy: i32) -> Delta {
        Delta {
            dx: Px::new(dx),
            dy: Px::new(dy),
        }
    }

    #[test]
    fn delta_adds_up_field_by_field_and_wraps() {
        let start = delta(i32::MAX - 1, i32::MIN);
        let total = start.accumulate(delta(3, -1));
        assert_eq!(total, delta(i32::MIN + 1, i32::MAX));
        assert_eq!(total.since(start), delta(3, -1));
    }
}
