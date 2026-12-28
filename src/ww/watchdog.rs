//! systemd's watchdog: `WATCHDOG=1` from the compositor's own calloop loop.
//!
//! A unit with `WatchdogSec=` gives niri `WATCHDOG_USEC`; niri then beats every half of it from a
//! timer on the main loop. The timer fires only while the loop dispatches, so a stuck loop (a
//! hung frame, a blocking call, a deadlock) stops the beats and systemd kills and restarts niri.
//!
//! Before each beat niri looks at the screen itself: every connected output's CRTC must show a
//! framebuffer of this niri. The kernel puts the text console there, past the DRM master, whenever
//! a program sets niri's VT to text mode, as systemd does when it starts a getty on it; niri hears
//! nothing of it and would not draw until something on the screen changes. An output that shows
//! something else at two looks in a row is drawn again; one that still does after `GIVE_UP_AFTER`
//! stops the beats until it shows niri's picture, so systemd restarts niri.
//!
//! Without `NOTIFY_SOCKET` or `WATCHDOG_USEC` (outside systemd, in tests) nothing is sent.

use std::ffi::OsStr;
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use calloop::{LoopHandle, RegistrationToken};

use crate::niri::State;

/// The datagram systemd reads as one heartbeat.
const BEAT: &[u8] = b"WATCHDOG=1\n";

/// The beat interval is the watchdog's timeout divided by this, as `sd_watchdog_enabled(3)`
/// advises.
const BEATS_PER_WATCHDOG: u32 = 2;

/// The longest time between two looks at the screen.
const LOOK_EVERY_MAX: Duration = Duration::from_secs(2);

/// An output without niri's picture for this long, drawn again at each look, stops the heartbeat.
const GIVE_UP_AFTER: Duration = Duration::from_secs(10);

/// A socket to systemd's notify address that sends heartbeats.
#[derive(Debug)]
pub struct Heartbeat {
    socket: UnixDatagram,
}

impl Heartbeat {
    /// Connects to `path`, a socket path or `@name` for an abstract address, as in `NOTIFY_SOCKET`.
    ///
    /// # Errors
    ///
    /// The socket cannot be made or connected.
    pub fn connect(path: &OsStr) -> io::Result<Self> {
        let bytes = path.as_bytes();
        let addr = match bytes.strip_prefix(b"@") {
            Some(name) => SocketAddr::from_abstract_name(name)?,
            None => SocketAddr::from_pathname(path)?,
        };
        let socket = UnixDatagram::unbound()?;
        socket.connect_addr(&addr)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket })
    }

    /// Sends one `WATCHDOG=1`.
    ///
    /// # Errors
    ///
    /// The datagram was not sent whole.
    pub fn beat(&self) -> io::Result<()> {
        let sent = self.socket.send(BEAT)?;
        if sent == BEAT.len() {
            Ok(())
        } else {
            Err(io::ErrorKind::WriteZero.into())
        }
    }
}

/// The heartbeat systemd asked for: its socket and the beat interval, or `None` without a watchdog.
///
/// # Errors
///
/// `NOTIFY_SOCKET` is set but cannot be connected.
pub fn from_env() -> io::Result<Option<(Heartbeat, Duration)>> {
    let Some(timeout) = sd_notify::watchdog_enabled() else {
        return Ok(None);
    };
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return Ok(None);
    };
    Ok(Some((Heartbeat::connect(&path)?, interval(timeout))))
}

/// How often to look at the screen and beat for a watchdog `timeout`.
fn interval(timeout: Duration) -> Duration {
    (timeout / BEATS_PER_WATCHDOG).min(LOOK_EVERY_MAX)
}

/// The outputs, as the watchdog sees them.
pub trait Screens {
    /// The connected outputs that should show niri's picture and do not, by connector name.
    fn foreign(&mut self) -> Vec<String>;
    /// Draws these outputs again, whole.
    fn redraw(&mut self, connectors: &[String]);
}

impl Screens for State {
    fn foreign(&mut self) -> Vec<String> {
        // Outputs switched off on purpose show nothing.
        if !self.niri.monitors_active {
            return Vec::new();
        }
        let tty = self.backend.tty_checked();
        tty.map_or_else(Vec::new, |tty| tty.outputs_without_own_framebuffer())
    }

    fn redraw(&mut self, connectors: &[String]) {
        if let Some(tty) = self.backend.tty_checked() {
            tty.reset_outputs(connectors);
        }
        self.niri.queue_redraw_all();
    }
}

/// Whether the outputs show niri's picture, look by look.
#[derive(Debug, Default)]
struct ScreenWatch {
    /// The first of the looks in a row that found an output without it.
    foreign_since: Option<Instant>,
    /// The heartbeat stands still.
    gave_up: bool,
}

impl ScreenWatch {
    /// Looks at `screens` at `now` and draws again what needs it; true: niri may beat.
    fn look(&mut self, screens: &mut impl Screens, now: Instant) -> bool {
        let foreign = screens.foreign();
        if foreign.is_empty() {
            if self.foreign_since.take().is_some() {
                info!("watchdog: every output shows niri's picture");
            }
            self.gave_up = false;
            return true;
        }
        let names = foreign.join(", ");
        // One look may fall between an output's start and its first frame.
        let Some(since) = self.foreign_since else {
            self.foreign_since = Some(now);
            return true;
        };
        let lasts = now.duration_since(since);
        if lasts < GIVE_UP_AFTER {
            warn!("watchdog: {names} shows a picture that is not niri's, drawing again");
        } else if !self.gave_up {
            self.gave_up = true;
            error!(
                "watchdog: {names} shows a picture that is not niri's for {lasts:?}, drawing again \
                 did not help; the heartbeat stops, so that systemd restarts niri"
            );
        }
        screens.redraw(&foreign);
        !self.gave_up
    }
}

/// Looks at the screen and beats every `every` from a timer on `handle`'s loop, first on the first
/// dispatch.
///
/// # Errors
///
/// The timer cannot be inserted.
pub fn insert<D: Screens>(
    handle: &LoopHandle<'static, D>,
    heartbeat: Heartbeat,
    every: Duration,
) -> calloop::Result<RegistrationToken> {
    let mut watch = ScreenWatch::default();
    handle
        .insert_source(Timer::immediate(), move |_, (), screens| {
            if watch.look(screens, Instant::now()) {
                if let Err(err) = heartbeat.beat() {
                    warn!("error sending the watchdog's heartbeat: {err:?}");
                }
            }
            TimeoutAction::ToDuration(every)
        })
        .map_err(|err| err.error)
}

/// Starts the heartbeat on niri's loop when systemd runs a watchdog; logs why it could not.
pub fn start(handle: &LoopHandle<'static, State>) {
    match from_env() {
        Ok(Some((heartbeat, every))) => match insert(handle, heartbeat, every) {
            Ok(_token) => info!("watchdog heartbeat every {every:?}"),
            Err(err) => warn!("error starting the watchdog's heartbeat: {err:?}"),
        },
        Ok(None) => {}
        Err(err) => warn!("error connecting to NOTIFY_SOCKET for the watchdog: {err:?}"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use calloop::EventLoop;

    use super::*;

    /// Outputs that show `foreign`, and heal once drawn again `heals_after` times.
    #[derive(Default)]
    struct FakeScreens {
        foreign: Vec<String>,
        redraws: usize,
        heals_after: Option<usize>,
    }

    impl FakeScreens {
        fn console_on_hdmi(heals_after: Option<usize>) -> Self {
            Self {
                foreign: vec!["HDMI-A-1".to_owned()],
                redraws: 0,
                heals_after,
            }
        }
    }

    impl Screens for FakeScreens {
        fn foreign(&mut self) -> Vec<String> {
            self.foreign.clone()
        }

        fn redraw(&mut self, connectors: &[String]) {
            assert_eq!(connectors, self.foreign);
            self.redraws += 1;
            if self.heals_after.is_some_and(|n| self.redraws >= n) {
                self.foreign.clear();
            }
        }
    }

    /// Looks every [`LOOK_EVERY_MAX`] for `looks` looks from `start`; whether niri beat at each.
    fn looks(
        watch: &mut ScreenWatch,
        screens: &mut FakeScreens,
        start: Instant,
        looks: u32,
    ) -> Vec<bool> {
        (0..looks)
            .map(|n| watch.look(screens, start + LOOK_EVERY_MAX * n))
            .collect()
    }

    #[test]
    fn own_picture_is_left_alone() {
        let mut screens = FakeScreens::default();
        let beats = looks(&mut ScreenWatch::default(), &mut screens, Instant::now(), 9);
        assert_eq!(beats, [true; 9]);
        assert_eq!(screens.redraws, 0);
    }

    #[test]
    fn console_on_the_output_is_drawn_over_at_the_second_look() {
        let mut screens = FakeScreens::console_on_hdmi(Some(1));
        let mut watch = ScreenWatch::default();
        let start = Instant::now();
        assert_eq!(looks(&mut watch, &mut screens, start, 1), [true]);
        assert_eq!(screens.redraws, 0, "a first frame may be on its way");
        assert!(watch.look(&mut screens, start + LOOK_EVERY_MAX));
        assert_eq!(screens.redraws, 1);
        assert!(watch.look(&mut screens, start + LOOK_EVERY_MAX * 2));
        assert_eq!(watch.foreign_since, None);
        assert_eq!(screens.redraws, 1);
    }

    #[test]
    fn output_that_stays_foreign_stops_the_heartbeat_until_it_heals() {
        let mut screens = FakeScreens::console_on_hdmi(None);
        let mut watch = ScreenWatch::default();
        let start = Instant::now();
        let beats = looks(&mut watch, &mut screens, start, 8);
        // 10 s after the first look, which is the sixth one.
        assert_eq!(beats, [true, true, true, true, true, false, false, false]);
        assert_eq!(screens.redraws, 7, "it goes on trying");
        screens.foreign.clear();
        assert!(watch.look(&mut screens, start + LOOK_EVERY_MAX * 8));
    }

    #[test]
    fn a_new_loss_gets_its_own_time() {
        let mut screens = FakeScreens::console_on_hdmi(Some(1));
        let mut watch = ScreenWatch::default();
        let start = Instant::now();
        looks(&mut watch, &mut screens, start, 3);
        screens.foreign = vec!["HDMI-A-1".to_owned()];
        screens.heals_after = None;
        let later = start + GIVE_UP_AFTER * 9;
        assert_eq!(looks(&mut watch, &mut screens, later, 3), [true; 3]);
    }

    /// A fake `NOTIFY_SOCKET` on an abstract address of its own: its `@name` and the bound socket.
    fn fake_notify_socket() -> (String, UnixDatagram) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "ww_niri-watchdog-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let addr = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let socket = UnixDatagram::bind_addr(&addr).unwrap();
        socket.set_nonblocking(true).unwrap();
        (format!("@{name}"), socket)
    }

    /// Every datagram waiting on `socket`.
    fn received(socket: &UnixDatagram) -> Vec<Vec<u8>> {
        let mut all = Vec::new();
        let mut buf = [0u8; 64];
        while let Ok(n) = socket.recv(&mut buf) {
            all.push(buf[..n].to_vec());
        }
        all
    }

    #[test]
    fn interval_is_half_the_timeout_and_at_most_the_look() {
        assert_eq!(
            interval(Duration::from_secs(3)),
            Duration::from_millis(1500)
        );
        assert_eq!(interval(Duration::from_secs(30)), LOOK_EVERY_MAX);
    }

    #[test]
    fn heartbeat_reaches_the_notify_socket() {
        let (path, socket) = fake_notify_socket();
        let mut screens = FakeScreens::default();
        let mut event_loop = EventLoop::<FakeScreens>::try_new().unwrap();
        let heartbeat = Heartbeat::connect(OsStr::new(&path)).unwrap();
        insert(&event_loop.handle(), heartbeat, Duration::from_secs(3600)).unwrap();

        event_loop
            .dispatch(Some(Duration::ZERO), &mut screens)
            .unwrap();

        assert_eq!(received(&socket), vec![BEAT.to_vec()]);
    }

    #[test]
    fn heartbeat_stops_while_the_loop_is_blocked() {
        let (path, socket) = fake_notify_socket();
        let mut screens = FakeScreens::default();
        let mut event_loop = EventLoop::<FakeScreens>::try_new().unwrap();
        let heartbeat = Heartbeat::connect(OsStr::new(&path)).unwrap();
        let every = Duration::from_millis(1);
        insert(&event_loop.handle(), heartbeat, every).unwrap();
        event_loop
            .dispatch(Some(Duration::ZERO), &mut screens)
            .unwrap();
        assert_eq!(received(&socket).len(), 1);

        // The loop is stuck: many intervals pass without a dispatch.
        std::thread::sleep(every * 20);
        assert!(
            received(&socket).is_empty(),
            "a beat came without a dispatch"
        );

        // The loop runs again: one beat, not one per missed interval.
        event_loop
            .dispatch(Some(Duration::ZERO), &mut screens)
            .unwrap();
        assert_eq!(received(&socket), vec![BEAT.to_vec()]);
    }
}
