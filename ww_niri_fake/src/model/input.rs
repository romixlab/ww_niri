//! The injected input: pointer moves, clicks, the wheel, keys and text, and what is held.

use exact_units::Fixed;
use ww_niri_api::{
    Button, InputErrorOwned, Modifiers, Point, PointerPosition, WindowId, WindowPoint,
};

use super::{
    Held, InputEntry, Mark, Model, Rect, ReleasedBy, HOLD_DEFAULT_US, INPUT_LOG_LEN_MAX,
    OUTPUT_HEIGHT_PX, OUTPUT_WIDTH_PX,
};
use crate::keys;

impl Model {
    pub(super) fn log(&mut self, entry: InputEntry) {
        if self.input_log.len() >= INPUT_LOG_LEN_MAX {
            self.input_log.pop_front();
        }
        self.input_log.push_back(entry);
    }

    pub(crate) fn input_log(&self) -> Vec<InputEntry> {
        self.input_log.iter().cloned().collect()
    }

    pub(crate) fn take_input_log(&mut self) -> Vec<InputEntry> {
        self.input_log.drain(..).collect()
    }

    pub(crate) fn pointer(&self) -> PointerPosition {
        let (x, y) = self.pointer;
        let under = (self.focused.iter())
            .chain(self.windows.iter().map(|w| &w.id))
            .filter_map(|id| self.window(*id))
            .find(|w| !w.hidden && w.workspace == self.workspace && w.rect().contains(x, y));
        PointerPosition {
            x: Fixed::new(x),
            y: Fixed::new(y),
            window: under.map(|w| WindowPoint {
                id: WindowId(w.id),
                x: Fixed::new(x - w.rect().x),
                y: Fixed::new(y - w.rect().y),
            }),
        }
    }

    /// A point in global space, on the output.
    fn global(&self, point: Point) -> Result<(i32, i32), InputErrorOwned> {
        let (x, y) = match point {
            Point::Global { x, y } => (x.get(), y.get()),
            Point::Window { id, x, y } => {
                let w = self.window(id.0).ok_or(InputErrorOwned::NoSuchWindow)?;
                if w.hidden || w.workspace != self.workspace {
                    return Err(InputErrorOwned::WindowNotVisible);
                }
                let r = w.rect();
                (r.x.saturating_add(x.get()), r.y.saturating_add(y.get()))
            }
            Point::Unknown(_) => return Err(InputErrorOwned::BadArgument),
        };
        if Rect::OUTPUT.contains(x, y) {
            Ok((x, y))
        } else {
            Err(InputErrorOwned::OffScreen)
        }
    }

    fn move_pointer(&mut self, to: (i32, i32)) {
        if self.pointer != to {
            self.set_lit(true);
            self.pointer = to;
            self.mark(Mark::Pointer);
        }
    }

    /// Moves to `at` when given; where the pointer is then.
    fn at(&mut self, at: Option<Point>) -> Result<(i32, i32), InputErrorOwned> {
        if let Some(at) = at {
            let to = self.global(at)?;
            self.move_pointer(to);
        }
        Ok(self.pointer)
    }

    pub(crate) fn move_to(&mut self, to: Point) -> Result<(), InputErrorOwned> {
        let to = self.global(to)?;
        self.move_pointer(to);
        Ok(())
    }

    /// Stops at the output's edges, as a mouse does.
    pub(crate) fn move_by(&mut self, dx: i32, dy: i32) -> Result<(), InputErrorOwned> {
        let (x, y) = self.pointer;
        let to = (
            x.saturating_add(dx).clamp(0, OUTPUT_WIDTH_PX - 1),
            y.saturating_add(dy).clamp(0, OUTPUT_HEIGHT_PX - 1),
        );
        self.move_pointer(to);
        Ok(())
    }

    pub(crate) fn click(
        &mut self,
        at: Option<Point>,
        button: Button,
        count: u8,
        modifiers: Modifiers,
    ) -> Result<(), InputErrorOwned> {
        check_button(button)?;
        if !(1..=3).contains(&count) {
            return Err(InputErrorOwned::BadArgument);
        }
        let (x, y) = self.at(at)?;
        self.log(InputEntry::Click {
            x,
            y,
            button,
            count,
            modifiers,
        });
        Ok(())
    }

    /// Presses a button for connection `holder`, or renews the hold limit of one held, which
    /// `holder` then holds.
    pub(crate) fn press(
        &mut self,
        holder: u64,
        button: Button,
        hold_ms: Option<u16>,
    ) -> Result<(), InputErrorOwned> {
        check_button(button)?;
        let until = self.now_us + hold_limit_us(hold_ms)?;
        if let Some(held) = self.held_buttons.iter_mut().find(|h| h.what == button) {
            (held.until_us, held.holder) = (until, holder);
        } else {
            self.held_buttons.push(Held {
                what: button,
                until_us: until,
                holder,
            });
            self.log(InputEntry::Press(button));
        }
        Ok(())
    }

    pub(crate) fn release(&mut self, button: Button) -> Result<(), InputErrorOwned> {
        check_button(button)?;
        self.held_buttons.retain(|h| h.what != button);
        self.log(InputEntry::Release {
            button,
            by: ReleasedBy::Call,
        });
        Ok(())
    }

    pub(crate) fn drag(
        &mut self,
        from: Point,
        to: Point,
        button: Button,
    ) -> Result<(), InputErrorOwned> {
        check_button(button)?;
        let from = self.global(from)?;
        let to = self.global(to)?;
        self.move_pointer(to);
        self.log(InputEntry::Drag { from, to, button });
        Ok(())
    }

    pub(crate) fn scroll(
        &mut self,
        at: Option<Point>,
        dx: i16,
        dy: i16,
        modifiers: Modifiers,
    ) -> Result<(), InputErrorOwned> {
        let (x, y) = self.at(at)?;
        self.log(InputEntry::Scroll {
            x,
            y,
            dx,
            dy,
            modifiers,
        });
        Ok(())
    }

    pub(crate) fn type_text(&mut self, text: &str) -> Result<(), InputErrorOwned> {
        keys::check_text(text)?;
        for ch in text.chars() {
            let mut one = [0; 4];
            // Checked: every character is on a key.
            self.tap_key(match ch {
                '\n' => "Return",
                '\t' => "Tab",
                ' ' => "space",
                ch => ch.encode_utf8(&mut one),
            })?;
        }
        self.log(InputEntry::Text(text.to_owned()));
        Ok(())
    }

    pub(crate) fn press_keys(&mut self, combo: &str) -> Result<(), InputErrorOwned> {
        keys::check_combo(combo)?;
        // With a modifier it is no claimed key.
        if !combo.contains('+') {
            self.tap_key(combo.trim())?;
        }
        self.log(InputEntry::Keys(combo.to_owned()));
        Ok(())
    }

    /// Holds a key down for connection `holder`, as [Self::press] a button.
    pub(crate) fn key_down(
        &mut self,
        holder: u64,
        key: &str,
        hold_ms: Option<u16>,
    ) -> Result<(), InputErrorOwned> {
        if !keys::is_key(key) {
            return Err(InputErrorOwned::UnknownKey(key.to_owned()));
        }
        let until = self.now_us + hold_limit_us(hold_ms)?;
        if let Some(held) = self.held_keys.iter_mut().find(|h| h.what == key) {
            (held.until_us, held.holder) = (until, holder);
        } else {
            self.key_goes_down(key);
            self.held_keys.push(Held {
                what: key.to_owned(),
                until_us: until,
                holder,
            });
            self.log(InputEntry::KeyDown(key.to_owned()));
        }
        Ok(())
    }

    pub(crate) fn key_up(&mut self, key: &str) -> Result<(), InputErrorOwned> {
        if !keys::is_key(key) {
            return Err(InputErrorOwned::UnknownKey(key.to_owned()));
        }
        self.held_keys.retain(|h| h.what != key);
        self.held_key_up(key.to_owned(), ReleasedBy::Call);
        Ok(())
    }

    /// Connection `holder` ended: what it held comes up, its covers lift, its claims go.
    pub(crate) fn release_held_by(&mut self, holder: u64) {
        self.lift_items_owned_by(holder);
        self.drop_claims_of(holder);
        let (released, held) = (self.held_buttons.drain(..)).partition(|h| h.holder == holder);
        self.held_buttons = held;
        for Held { what: button, .. } in released {
            self.log(InputEntry::Release {
                button,
                by: ReleasedBy::LinkDown,
            });
        }
        let (released, held) = (self.held_keys.drain(..)).partition(|h| h.holder == holder);
        self.held_keys = held;
        for Held { what: key, .. } in released {
            self.held_key_up(key, ReleasedBy::LinkDown);
        }
    }
}

fn check_button(button: Button) -> Result<(), InputErrorOwned> {
    match button {
        Button::Unknown(_) => Err(InputErrorOwned::BadArgument),
        _ => Ok(()),
    }
}

/// A press's hold limit: the default for `None`, a zero limit refused.
fn hold_limit_us(hold_ms: Option<u16>) -> Result<u64, InputErrorOwned> {
    match hold_ms {
        None => Ok(HOLD_DEFAULT_US),
        Some(0) => Err(InputErrorOwned::BadArgument),
        Some(ms) => Ok(u64::from(ms) * 1000),
    }
}
