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
/// The ranges `ww.kdl` may give, in LU.
pub const RANGES: std::ops::RangeInclusive<u8> = 20..=90;
/// Its priority, in the band of status of what plays.
const PRIORITY: u8 = 224;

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
    /// Show the volume in LU, this many of them from silence to the sink's 100 %; `None`: percent.
    pub range: Option<u8>,
}

/// A volume in LU: equal steps are equal to the ear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    /// 0 is silence, `full` the sink at 100 %; a boost is above it.
    pub number: u16,
    pub full: u16,
}

impl Reading {
    /// The sink at `sink` percent on a scale of `range` LU. PipeWire's percent is the cube root of
    /// the factor, so a tenth of it is 60 dB. Pult's `pult_loudness::Scale` has the same formula,
    /// and both have the same table in a test.
    fn of(sink: u16, range: u8) -> Self {
        let full = u16::from(range);
        let number = if sink == 0 {
            0
        } else {
            let level = 60. * (f64::from(sink) / 100.).log10();
            // 1 is all that is under the range.
            (f64::from(range) + level).round().max(1.) as u16
        };
        Self { number, full }
    }

    /// The tenths of `full` it fills, to the nearest.
    pub fn tenths(self) -> u16 {
        (self.number.min(self.full) * 10 + self.full / 2) / self.full
    }
}

impl std::fmt::Display for Reading {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} LU", self.number)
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
        }
    }
}

impl Indicator {
    /// What it says for a sink at `volume` percent; `None`: the percent.
    pub fn reading(&self, volume: u16) -> Option<Reading> {
        self.range.map(|range| Reading::of(volume, range))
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
            let reading = indicator.reading(sink).unwrap();
            assert_eq!(reading.number, number, "the sink at {sink} %");
        }
        let boost = indicator.reading(150).unwrap();
        assert_eq!((boost.tenths(), boost.to_string()), (10, "61 LU".into()));
        assert_eq!(Indicator::default().reading(50), None);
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
