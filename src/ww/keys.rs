//! Keys that API connections claimed (`input.keyboard.claim_keys`): a press and release of a
//! claimed key goes to the claimer as an event and not to the focused window.
//!
//! A claimer that is gone, hangs or does not listen never keeps a key from the window: claims end
//! with their connection and at their deadline, and a key is kept from the window only once the
//! event waits for a connection.

use std::collections::HashMap;
use std::time::Instant;

use smithay::backend::input::Keycode;
use smithay::input::keyboard::{keysyms, Keysym};
use ww_niri_api::{ClaimOverOwned, EventOwned, InputErrorOwned, KeyClaimInfoOwned, KeyClaimOwned};

use super::hub::Hub;
use super::input::keysym;

/// A checked claim and the keysym its name stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    sym: Keysym,
    claim: KeyClaimOwned,
}

/// What has the keyboard focus, as claims tell it apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus<'a> {
    Nothing,
    Window {
        app_id: Option<&'a str>,
    },
    /// A layer-shell surface: a bar, a launcher.
    Layer,
}

/// One connection's claims, until `until`.
struct Owner {
    id: u64,
    claims: Vec<Claim>,
    until: Instant,
}

/// Every connection's claims, and the claimed keys held down.
#[derive(Default)]
pub struct Claims {
    /// In the order they came: the last gets a key first.
    owners: Vec<Owner>,
    /// The claimer of each claimed key held down, and the key's name as claimed.
    down: HashMap<Keycode, (u64, String)>,
}

/// Finds the keysyms of a connection's claims, checked against the limits.
pub fn resolve(claims: Vec<KeyClaimOwned>) -> Result<Vec<Claim>, InputErrorOwned> {
    (claims.into_iter())
        .map(|claim| {
            let sym =
                keysym(&claim.key).ok_or_else(|| InputErrorOwned::UnknownKey(claim.key.clone()))?;
            if is_reserved(sym) {
                return Err(InputErrorOwned::BadArgument);
            }
            Ok(Claim { sym, claim })
        })
        .collect()
}

/// A modifier, or a key niri keeps for itself whatever its config says.
fn is_reserved(sym: Keysym) -> bool {
    use keysyms::*;

    sym.is_modifier_key()
        || (KEY_XF86Switch_VT_1..=KEY_XF86Switch_VT_12).contains(&sym.raw())
        || sym.raw() == KEY_XF86PowerOff
}

impl Claim {
    fn acts_over(&self, focus: Focus<'_>) -> bool {
        match (&self.claim.over, focus) {
            (ClaimOverOwned::Anything, _) | (ClaimOverOwned::Apps(_), Focus::Nothing) => true,
            (ClaimOverOwned::Apps(apps), Focus::Window { app_id: Some(id) }) => {
                apps.iter().any(|app| app == id)
            }
            _ => false,
        }
    }
}

impl Claims {
    /// Replaces the claims of connection `owner`: a renewal keeps its place, new ones come
    /// before the others'. Claims past their end at `now` go.
    pub fn set(&mut self, owner: u64, claims: Vec<Claim>, until: Instant, now: Instant) {
        self.owners.retain(|o| o.until > now);
        if claims.is_empty() {
            self.owners.retain(|o| o.id != owner);
        } else if let Some(o) = self.owners.iter_mut().find(|o| o.id == owner) {
            (o.claims, o.until) = (claims, until);
        } else {
            self.owners.push(Owner {
                id: owner,
                claims,
                until,
            });
        }
    }

    /// Connection `owner` ended.
    pub fn drop_owned_by(&mut self, owner: u64) {
        self.owners.retain(|o| o.id != owner);
        self.down.retain(|_, (o, _)| *o != owner);
    }

    /// The claims in force at `now`, those that get a key first at the front.
    fn in_force(&self, now: Instant) -> impl Iterator<Item = &Owner> {
        self.owners.iter().rev().filter(move |o| o.until > now)
    }

    /// Every claim at `now` as `owner` sees them, those that get a key first at the front.
    pub fn list(&self, owner: u64, now: Instant) -> Vec<KeyClaimInfoOwned> {
        self.in_force(now)
            .flat_map(|o| {
                o.claims.iter().map(move |claim| KeyClaimInfoOwned {
                    claim: claim.claim.clone(),
                    own: o.id == owner,
                })
            })
            .collect()
    }

    /// Key `code`, which makes any of `syms`, went down at `now`: tells its claimer. False when
    /// it is for the window: nobody claims it over `focus`, or no claimer can take the event.
    pub fn press(
        &mut self,
        hub: &Hub,
        code: Keycode,
        syms: &[Keysym],
        focus: Focus<'_>,
        now: Instant,
    ) -> bool {
        let taker = self.in_force(now).find_map(|o| {
            let claim = (o.claims.iter()).find(|c| syms.contains(&c.sym) && c.acts_over(focus))?;
            let key = &claim.claim.key;
            tell(hub, o.id, key.clone(), true).then(|| (o.id, key.clone()))
        });
        let Some(taker) = taker else {
            return false;
        };
        self.down.insert(code, taker);
        true
    }

    /// Key `code` came up: tells the claimer that heard it go down.
    pub fn release(&mut self, hub: &Hub, code: Keycode) {
        if let Some((owner, key)) = self.down.remove(&code) {
            // A claimer too far behind for it lists again, as after any missed event.
            tell(hub, owner, key, false);
        }
    }

    /// Every key counts as up: niri stops following the keyboard.
    pub fn release_all(&mut self, hub: &Hub) {
        for (_, (owner, key)) in self.down.drain() {
            tell(hub, owner, key, false);
        }
    }
}

/// Whether the event waits for connection `owner`.
fn tell(hub: &Hub, owner: u64, key: String, pressed: bool) -> bool {
    hub.emit_to(owner, &EventOwned::ClaimedKey { key, pressed })
}

impl super::WwServer {
    /// Key `code` came up.
    pub fn claimed_key_up(&mut self, code: Keycode) {
        self.key_claims.release(&self.services.hub, code);
    }

    /// Every key counts as up.
    pub fn claimed_keys_up(&mut self) {
        self.key_claims.release_all(&self.services.hub);
    }
}

mod niri_state {
    use std::time::Instant;

    use niri_config::Modifiers;
    use smithay::backend::input::Keycode;
    use smithay::input::keyboard::Keysym;

    use super::Focus;
    use crate::niri::{KeyboardFocus, State};
    use crate::utils::with_toplevel_role;

    impl State {
        /// A key went down that makes `modified`, or `raw` without its modifiers; whether its
        /// claimer took it.
        pub fn ww_claimed_key_down(
            &mut self,
            code: Keycode,
            modified: Option<Keysym>,
            raw: &[Keysym],
            modifiers: Modifiers,
        ) -> bool {
            let held = Modifiers::CTRL | Modifiers::SHIFT | Modifiers::ALT | Modifiers::SUPER;
            let niri = &mut self.niri;
            if modifiers.intersects(held)
                || niri.is_locked()
                || niri.screenshot_ui.is_open()
                || niri.window_mru_ui.is_open()
            {
                return false;
            }
            let app_id;
            let focus = match &niri.keyboard_focus {
                KeyboardFocus::Layout { surface: None } => Focus::Nothing,
                KeyboardFocus::Layout { surface: Some(_) } => {
                    app_id = (niri.layout.focus()).and_then(|mapped| {
                        with_toplevel_role(mapped.toplevel(), |role| role.app_id.clone())
                    });
                    Focus::Window {
                        app_id: app_id.as_deref(),
                    }
                }
                KeyboardFocus::LayerShell { .. } => Focus::Layer,
                KeyboardFocus::LockScreen { .. }
                | KeyboardFocus::ScreenshotUi
                | KeyboardFocus::ExitConfirmDialog
                | KeyboardFocus::Overview
                | KeyboardFocus::Mru => return false,
            };
            let syms: Vec<Keysym> = modified.into_iter().chain(raw.iter().copied()).collect();
            let ww = &mut niri.ww;
            ww.key_claims
                .press(&ww.services.hub, code, &syms, focus, Instant::now())
        }
    }
}
