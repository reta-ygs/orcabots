use crate::{
    domain::*,
    orca::{OrcaClient, Process, receipt},
    tui,
};
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use std::io::{Read, stdin};

#[derive(Parser)]
#[command(version, about = "Open the Orca bot inbox")]
struct Cli {
    #[arg(long, global = true)]
    orca_bin: Option<String>,
    #[arg(long, global = true)]
    env: Option<String>,
    #[arg(long, global = true)]
    run: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
enum Command {
    Inbox {
        #[arg(long)]
        json: bool,
    },
    Ask {
        bot: String,
        text: Option<String>,
        #[arg(long)]
        chat: Option<String>,
        #[arg(long, conflicts_with = "mail")]
        now: bool,
        #[arg(long, conflicts_with = "mail")]
        wait: bool,
        #[arg(long)]
        mail: bool,
        #[arg(long)]
        retry_request: Option<String>,
    },
    Reply {
        item: String,
        text: Option<String>,
    },
}
fn input(text: Option<String>) -> Result<String> {
    if let Some(t) = text {
        return Ok(t);
    }
    let mut s = String::new();
    stdin().read_to_string(&mut s)?;
    Ok(s)
}
pub async fn run() -> Result<()> {
    let args = Cli::parse();
    let client = Process::new(args.orca_bin, args.env);
    match args.command {
        None => tui::run(client, args.run).await?,
        Some(Command::Inbox { json }) => {
            let inbox = inbox(&client, args.run.as_deref(), |_| {}).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&inbox)?)
            } else {
                for w in inbox.warnings {
                    eprintln!("{w}")
                }
                for r in inbox.rows.iter().filter(|r| r.visible(0)) {
                    println!("{:<13} {}  {}  {}", r.state, r.bot.name, r.title, r.key())
                }
            }
        }
        Some(Command::Ask {
            bot,
            text,
            chat,
            now,
            wait: observe,
            mail,
            retry_request,
        }) => {
            let matches: Vec<_> = bots(&client)
                .await?
                .into_iter()
                .filter(|b| b.name == bot || b.id == bot)
                .collect();
            ensure!(
                matches.len() == 1,
                "Unknown or ambiguous bot, select the environment and a unique bot"
            );
            let bot = matches.into_iter().next().unwrap();
            ensure!(!bot.remote(), "Select the server via --env");
            let (target, action) = if chat.as_deref() == Some("new") {
                ensure!(
                    !observe && !now,
                    "New chat uses orchestration and cannot --wait or --now"
                );
                (Target::Bot, Action::New)
            } else {
                let c = chats(&client, &bot)
                    .await?
                    .into_iter()
                    .find(|c| !c.closed && chat.as_ref().map_or(c.home, |id| id == &c.id))
                    .context("No open matching chat, use --chat new")?;
                (
                    Target::Chat(c),
                    if now {
                        Action::Now
                    } else if mail {
                        Action::Mail
                    } else {
                        Action::Send
                    },
                )
            };
            let row = Row {
                bot,
                target,
                title: String::new(),
                state: String::new(),
                updated: 0,
                unread: false,
            };
            Support::probe(&client)
                .await
                .check(&row, action, observe, retry_request.is_some())?;
            let reply = send(
                &client,
                &row,
                action,
                &input(text)?,
                retry_request.as_deref(),
            )
            .await?;
            println!("{reply}");
            if observe {
                let id = receipt(&reply).context("Accepted without requestId, cannot wait")?;
                println!("{}", wait(&client, id).await?);
                println!("{}", detail(&client, &row.target, None).await?);
            }
        }
        Some(Command::Reply { item, text }) => {
            let text = input(text)?;
            ensure!(!text.trim().is_empty(), "Empty comment");
            println!(
                "{}",
                client
                    .call(
                        &["bot", "item", "comment", &item, "--text-file", "-"],
                        Some(&text)
                    )
                    .await?
            );
        }
    }
    Ok(())
}
