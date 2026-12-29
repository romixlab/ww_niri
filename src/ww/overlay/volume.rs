//! ww_niri's own volume indicator: one overlay item, shown on every change of the default sink's
//! volume or mute and for [LASTS] after the last, at the place the `volume-indicator` line of
//! `ww.kdl` gives.
//!
//! The compositor owns it as [OWNER], an owner no connection ever is, so no client can lift or
//! replace it and it never takes another item's key.

use std::time::Duration;

use ww_niri_api::{
    Anchor, At, BackdropOwned, ContentOwned, ItemOwned, PlaceOwned, Px, SurfaceOwned,
};

/// The compositor as an item's owner; connections are numbered from 1.
pub const OWNER: u64 = 0;
/// The indicator's key.
pub const KEY: &str = "volume";
/// How long it stays after the last change.
pub const LASTS: Duration = Duration::from_millis(1500);
/// The ranges `ww.kdl` may give, in LU or dB.
pub const RANGES: std::ops::RangeInclusive<u8> = 20..=100;
/// The longest unit `ww.kdl` may give, in bytes.
pub const UNIT_LEN_MAX: usize = 16;
/// Its priority, in the band of status of what plays.
const PRIORITY: u8 = 224;

/// What the default sink plays on, which says how its volume is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeardOn {
    /// The TV's own output: `range-lu` holds for it.
    Speakers,
    /// Bluetooth headphones, alone or together with the speakers: always percent, because
    /// `range-lu` was measured for the speakers.
    Headphones,
}

impl HeardOn {
    /// By the sink's name: PipeWire's Bluetooth sinks, and the one `pult_hub` makes to play on
    /// headphones and speakers together.
    pub fn of(sink: &str) -> Self {
        if sink.starts_with("bluez_output.") || sink == "pult_both" {
            Self::Headphones
        } else {
            Self::Speakers
        }
    }
}

/// Where the indicator sits and what it says, from `ww.kdl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Indicator {
    pub anchor: Anchor,
    pub dx: i32,
    pub dy: i32,
    /// An output by connector name; `None`: the focused one.
    pub output: Option<String>,
    pub label: String,
    /// The label while the sink is muted.
    pub muted_label: String,
    /// Show the volume in steps of one decibel, this many of them from silence to the sink's
    /// 100 %; `None`: percent.
    pub range: Option<u8>,
    /// What stands behind the number of `range`.
    pub unit: String,
}

/// A volume in LU or dB: equal steps are equal to the ear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    /// 0 is silence, `full` the sink at 100 %; a boost is above it.
    pub number: u16,
    pub full: u16,
    pub unit: String,
}

impl Reading {
    /// The sink at `sink` percent on a scale of `range` `unit`s. PipeWire's percent is the cube
    /// root of the factor, so a tenth of it is 60 dB. Pult's `pult_loudness::Scale` has the same
    /// formula, and both have the same table in a test.
    fn of(sink: u16, range: u8, unit: &str) -> Self {
        let full = u16::from(range);
        let number = if sink == 0 {
            0
        } else {
            let level = 60. * (f64::from(sink) / 100.).log10();
            // 1 is all that is under the range.
            (f64::from(range) + level).round().max(1.) as u16
        };
        Self {
            number,
            full,
            unit: unit.to_owned(),
        }
    }

    /// The tenths of `full` it fills, to the nearest.
    pub fn tenths(&self) -> u16 {
        (self.number.min(self.full) * 10 + self.full / 2) / self.full
    }
}

impl std::fmt::Display for Reading {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.number, self.unit)
    }
}

impl Default for Indicator {
    /// Top right, 40 px in from both edges.
    fn default() -> Self {
        Self {
            anchor: Anchor::TopRight,
            dx: -40,
            dy: 40,
            output: None,
            label: "Volume".to_owned(),
            muted_label: "Muted".to_owned(),
            range: None,
            unit: "LU".to_owned(),
        }
    }
}

impl Indicator {
    /// What it says for a sink at `volume` percent, heard `on`; `None`: the percent.
    pub fn reading(&self, volume: u16, on: HeardOn) -> Option<Reading> {
        self.range
            .filter(|_| on == HeardOn::Speakers)
            .map(|range| Reading::of(volume, range, &self.unit))
    }

    /// The item for a sink at `volume` percent, `muted` or not.
    pub fn item(&self, volume: u16, muted: bool) -> ItemOwned {
        let label = if muted {
            &self.muted_label
        } else {
            &self.label
        };
        ItemOwned {
            place: PlaceOwned {
                on: SurfaceOwned::Output(self.output.clone()),
                at: At::Anchor {
                    anchor: self.anchor,
                    dx: Px::new(self.dx),
                    dy: Px::new(self.dy),
                },
            },
            content: ContentOwned::Meter {
                label: label.clone(),
                percent: volume,
            },
            backdrop: BackdropOwned {
                blur: 2,
                dim: 70,
                ..BackdropOwned::default()
            },
            priority: PRIORITY,
            lasts: Some(exact_units::Fixed::new(
                u32::try_from(LASTS.as_millis()).expect("1.5 s fits"),
            )),
            mute: false,
            dismissible: false,
            report_shown: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pult's `pult_loudness::Scale` has the same table: the TV and the phone show one number.
    #[test]
    fn the_numbers_shown_on_the_tv_and_the_phone() {
        let indicator = Indicator {
            range: Some(50),
            ..Indicator::default()
        };
        let table = [
            (0, 0),
            (1, 1),
            (20, 8),
            (30, 19),
            (50, 32),
            (80, 44),
            (100, 50),
            (120, 55),
            (150, 61),
        ];
        for (sink, number) in table {
            let reading = indicator.reading(sink, HeardOn::Speakers).unwrap();
            assert_eq!(reading.number, number, "the sink at {sink} %");
        }
        let boost = indicator.reading(150, HeardOn::Speakers).unwrap();
        assert_eq!((boost.tenths(), boost.to_string()), (10, "61 LU".into()));
        assert_eq!(Indicator::default().reading(50, HeardOn::Speakers), None);
        let at_seat = Indicator {
            range: Some(78),
            unit: "дБА".to_owned(),
            ..Indicator::default()
        };
        let reading = at_seat.reading(50, HeardOn::Speakers).unwrap();
        assert_eq!(
            (reading.tenths(), reading.to_string()),
            (8, "60 дБА".into())
        );
    }

    #[test]
    fn headphones_are_shown_in_percent() {
        let indicator = Indicator {
            range: Some(50),
            ..Indicator::default()
        };
        for (sink, on) in [
            ("bluez_output.AA_BB_CC_DD_EE_FF.1", HeardOn::Headphones),
            ("pult_both", HeardOn::Headphones),
            (
                "alsa_output.pci-0000_00_1f.3.hdmi-stereo",
                HeardOn::Speakers,
            ),
        ] {
            assert_eq!(HeardOn::of(sink), on, "{sink}");
            let in_percent = indicator.reading(40, on).is_none();
            assert_eq!(in_percent, on == HeardOn::Headphones, "{sink}");
        }
    }

    #[test]
    fn default_item_passes_the_api_checks() {
        let indicator = Indicator::default();
        for (volume, muted) in [(0, false), (45, false), (150, true)] {
            let item = indicator.item(volume, muted);
            assert_eq!(item.check(KEY), Ok(Some(LASTS)));
        }
        let ContentOwned::Meter { label, percent } = indicator.item(30, true).content else {
            panic!("a meter");
        };
        assert_eq!((label.as_str(), percent), ("Muted", 30));
    }
}
