//! Keys that connections claimed: who gets a key pressed on the TV, as ww_niri decides it.

use exact_units::Millis;
use ww_niri_api::{ClaimOverOwned, EventOwned, InputErrorOwned, KeyClaimInfoOwned, KeyClaimOwned};

use super::{InputEntry, Model, Out, ReleasedBy};
use crate::keys;

/// One connection's claims, until `until_us`.
struct Owner {
    id: u64,
    claims: Vec<KeyClaimOwned>,
    until_us: u64,
}

/// Every connection's claims, and the claimed keys held down.
#[derive(Default)]
pub(super) struct Claims {
    /// In the order they came: the last gets a key first.
    owners: Vec<Owner>,
    /// The claimed keys held down: the key pressed, its claimer, its name as claimed.
    down: Vec<(String, u64, String)>,
    /// The connections with an events stream open: no other can take a key.
    listening: Vec<u64>,
}

fn acts_over(claim: &KeyClaimOwned, focused: Option<&str>) -> bool {
    match (&claim.over, focused) {
        (ClaimOverOwned::Anything, _) | (_, None) => true,
        (ClaimOverOwned::Apps(apps), Some(id)) => apps.iter().any(|app| app == id),
        (ClaimOverOwned::Unknown(_), _) => false,
    }
}

impl Model {
    /// Replaces the claims of connection `owner`, after checking them; a renewal keeps its place.
    pub(crate) fn claim_keys(
        &mut self,
        owner: u64,
        claims: Vec<KeyClaimOwned>,
        lasts: Millis<u32>,
    ) -> Result<(), InputErrorOwned> {
        KeyClaimOwned::check_all(&claims, lasts)?;
        for KeyClaimOwned { key, .. } in &claims {
            if keys::is_reserved(key) {
                return Err(InputErrorOwned::BadArgument);
            }
            if !keys::is_key(key) {
                return Err(InputErrorOwned::UnknownKey(key.clone()));
            }
        }
        let now = self.now_us;
        let until_us = now + u64::from(lasts.get()) * 1000;
        let owners = &mut self.claims.owners;
        owners.retain(|o| o.until_us > now);
        if claims.is_empty() {
            owners.retain(|o| o.id != owner);
        } else if let Some(o) = owners.iter_mut().find(|o| o.id == owner) {
            (o.claims, o.until_us) = (claims, until_us);
        } else {
            owners.push(Owner {
                id: owner,
                claims,
                until_us,
            });
        }
        Ok(())
    }

    /// The claims not yet at their end, those that get a key first at the front.
    fn claims_in_force(&self) -> impl Iterator<Item = &Owner> {
        let now = self.now_us;
        (self.claims.owners.iter().rev()).filter(move |o| o.until_us > now)
    }

    /// Every claim as `owner` sees them, those that get a key first at the front.
    pub(crate) fn claimed_keys(&self, owner: u64) -> Vec<KeyClaimInfoOwned> {
        self.claims_in_force()
            .flat_map(|o| {
                o.claims.iter().map(move |claim| KeyClaimInfoOwned {
                    claim: claim.clone(),
                    own: o.id == owner,
                })
            })
            .collect()
    }

    /// Connection `owner` opened its events stream, or closed it.
    pub(crate) fn set_listening(&mut self, owner: u64, open: bool) {
        self.claims.listening.retain(|o| *o != owner);
        if open {
            self.claims.listening.push(owner);
        }
    }

    /// Connection `owner` ended.
    pub(super) fn drop_claims_of(&mut self, owner: u64) {
        self.set_listening(owner, false);
        self.claims.owners.retain(|o| o.id != owner);
        self.claims.down.retain(|(_, o, _)| *o != owner);
    }

    /// `key` goes down; whether a claimer took it.
    pub(super) fn key_goes_down(&mut self, key: &str) -> bool {
        // As on a box that binds its power key.
        if !keys::is_same(key, "XF86PowerOff") {
            self.set_lit(true);
        }
        if self
            .held_keys
            .iter()
            .any(|h| keys::is_modifier_key(&h.what))
        {
            return false;
        }
        let focused = self.focused.and_then(|id| self.window(id));
        let focused = focused.map(|w| w.app_id.as_str());
        let taker = self
            .claims_in_force()
            .filter(|o| self.claims.listening.contains(&o.id))
            .find_map(|o| {
                let claim = (o.claims.iter())
                    .find(|c| keys::is_same(&c.key, key) && acts_over(c, focused))?;
                Some((o.id, claim.key.clone()))
            });
        let Some((owner, name)) = taker else {
            return false;
        };
        (self.claims.down).push((key.to_owned(), owner, name.clone()));
        self.tell_claimer(owner, name, true);
        true
    }

    /// `key` comes up: the claimer that heard it go down hears it.
    pub(super) fn key_comes_up(&mut self, key: &str) {
        if let Some(at) = self.claims.down.iter().position(|(k, ..)| k == key) {
            let (_, owner, name) = self.claims.down.remove(at);
            self.tell_claimer(owner, name, false);
        }
    }

    /// A key held through the API comes up.
    pub(super) fn held_key_up(&mut self, key: String, by: ReleasedBy) {
        self.key_comes_up(&key);
        self.log(InputEntry::KeyUp { key, by });
    }

    /// A press and release of `key`; whether a claimer took it.
    pub(crate) fn tap_key(&mut self, key: &str) -> Result<bool, InputErrorOwned> {
        if !keys::is_key(key) {
            return Err(InputErrorOwned::UnknownKey(key.to_owned()));
        }
        let taken = self.key_goes_down(key);
        self.key_comes_up(key);
        Ok(taken)
    }

    fn tell_claimer(&mut self, owner: u64, key: String, pressed: bool) {
        self.push(Out::EventTo(owner, EventOwned::ClaimedKey { key, pressed }));
    }
}
