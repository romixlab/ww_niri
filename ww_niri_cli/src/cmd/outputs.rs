//! `wwn outputs list`, `on`, `off`.

use anyhow::Result;
use clap::{ArgMatches, Command};
use ww_niri_client::Tv;

use crate::connect::json;
use crate::output;
use crate::registry::{BoxFuture, CommandDef};

fn command() -> Command {
    Command::new("outputs")
        .about("The TV's monitors")
        .subcommand_required(true)
        .subcommand(Command::new("list").about("Every connected output"))
        .subcommand(Command::new("on").about("Lights every output"))
        .subcommand(
            Command::new("off")
                .about("Makes every output dark, until `on`, a key or a pointer movement"),
        )
}

fn run<'a>(tv: &'a Tv, matches: &'a ArgMatches) -> BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        let lit = match matches.subcommand_name() {
            Some("on") => Some(true),
            Some("off") => Some(false),
            _ => None,
        };
        if let Some(lit) = lit {
            tv.outputs().set_lit(lit).await?;
            let text = if lit { "lit" } else { "dark" };
            output::emit(json(matches), serde_json::json!({ "lit": lit }), text);
            return Ok(());
        }
        let outputs = tv.list_outputs().await?;
        let (value, text) = output::outputs(&outputs);
        output::emit(json(matches), value, &text);
        Ok(())
    })
}

inventory::submit! { CommandDef { name: "outputs", order: 11, command, run } }
