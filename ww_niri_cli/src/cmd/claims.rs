//! `wwn claim-keys`, `wwn claims`: keys pressed on the TV that go to a client.

use std::time::Duration;

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};
use tokio::sync::broadcast::error::RecvError;
use ww_niri_api::{ClaimOverOwned, KeyClaimOwned};
use ww_niri_client::Tv;

use crate::connect::json;
use crate::output;
use crate::registry::{BoxFuture, CommandDef};

/// How long the claims outlive a `wwn` that hangs.
const LASTS: Duration = Duration::from_secs(10);
/// How often they are renewed: a renewal may be late twice.
const RENEW_EVERY: Duration = Duration::from_secs(3);

fn claim_command() -> Command {
    Command::new("claim-keys")
        .about(
            "Takes keys pressed on the TV from the focused window and prints each press and \
             release, until Ctrl+C",
        )
        .after_help(
            "Examples:\n  wwn claim-keys Menu\n  wwn claim-keys Up Down Return --over mpv\n\n\
             Keys are xkb keysym names, as `wwn keys` takes them.",
        )
        .arg(
            Arg::new("key")
                .required(true)
                .num_args(1..)
                .help("A keysym name: `Up`, `Return`, `XF86Back`, `5`"),
        )
        .arg(
            Arg::new("over")
                .long("over")
                .value_name("APP_ID")
                .action(ArgAction::Append)
                .help(
                    "Only while a window with this app id, or nothing, has the focus; repeatable",
                ),
        )
}

fn claim_run<'a>(tv: &'a Tv, matches: &'a ArgMatches) -> BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        let json = json(matches);
        let apps: Vec<String> = (matches.get_many::<String>("over"))
            .map(|apps| apps.cloned().collect())
            .unwrap_or_default();
        let over = if apps.is_empty() {
            ClaimOverOwned::Anything
        } else {
            ClaimOverOwned::Apps(apps)
        };
        let claims: Vec<KeyClaimOwned> = (matches.get_many::<String>("key").expect("required"))
            .map(|key| KeyClaimOwned {
                key: key.clone(),
                over: over.clone(),
            })
            .collect();
        let mut keys = tv.claimed_keys();
        let mut renew = tokio::time::interval(RENEW_EVERY);
        loop {
            tokio::select! {
                _ = renew.tick() => tv.keyboard().claim_keys(claims.clone(), LASTS).await?,
                key = keys.recv() => match key {
                    Ok(key) => anstream::println!("{}", output::claimed_key(json, &key)),
                    Err(RecvError::Lagged(missed)) => anstream::eprintln!("{missed} presses missed"),
                    Err(RecvError::Closed) => bail!("the connection to the TV ended"),
                },
                _ = tokio::signal::ctrl_c() => return Ok(()),
            }
        }
    })
}

fn list_command() -> Command {
    Command::new("claims").about("Keys the TV's clients claim, those served first at the top")
}

fn list_run<'a>(tv: &'a Tv, matches: &'a ArgMatches) -> BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        let claims = tv.list_claimed_keys().await?;
        let (value, text) = output::claims(&claims);
        output::emit(json(matches), value, &text);
        Ok(())
    })
}

inventory::submit! { CommandDef { name: "claim-keys", order: 53, command: claim_command, run: claim_run } }
inventory::submit! { CommandDef { name: "claims", order: 54, command: list_command, run: list_run } }
