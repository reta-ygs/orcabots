use crate::orca::OrcaClient;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Reverse;

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Bot {
    pub name: String,
    pub id: String,
    pub server: Option<Value>,
    pub client: Option<Value>,
    pub specialty: Option<String>,
}
impl Bot {
    pub fn remote(&self) -> bool {
        self.server.is_some() || self.client.is_some()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    pub title: Option<String>,
    pub last_activity_at: u64,
    pub home: bool,
    pub closed: bool,
    pub unread: bool,
}

#[derive(Debug, Clone, Serialize)]
pub enum Target {
    Chat(Chat),
    Bot,
    Item(Value),
    Gate(Value),
}
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub bot: Bot,
    pub target: Target,
    pub title: String,
    pub state: String,
    pub updated: u64,
    pub unread: bool,
}
impl Row {
    pub fn key(&self) -> String {
        match &self.target {
            Target::Chat(c) => format!("chat:{}", c.id),
            Target::Bot => format!(
                "bot:{}:{}:{:?}:{:?}",
                self.bot.name, self.bot.id, self.bot.server, self.bot.client
            ),
            Target::Item(v) => format!("item:{}", field(v, "uid")),
            Target::Gate(v) => format!("gate:{}", field(v, "id")),
        }
    }
    pub fn priority(&self) -> (u8, Reverse<u64>) {
        (
            match self.state.as_str() {
                "needs-you" => 0,
                "blocked" | "waiting" | "pending" => 1,
                "working" | "in-progress" => 2,
                _ if self.unread => 3,
                _ => 4,
            },
            Reverse(self.updated),
        )
    }
    pub fn visible(&self, tab: usize) -> bool {
        match tab {
            1 => matches!(self.target, Target::Chat(_) | Target::Bot),
            2 => matches!(self.target, Target::Item(_) | Target::Gate(_)),
            _ => match &self.target {
                Target::Chat(c) => !c.closed,
                Target::Item(_) => !matches!(self.state.as_str(), "done" | "canceled"),
                _ => true,
            },
        }
    }
}
pub fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map_or(&[], Vec::as_slice)
}
pub fn session(id: &str) -> String {
    format!(
        "orca_session_id:{}",
        id.trim_start_matches("orca_session_id:")
    )
}

#[derive(Default, Serialize)]
pub struct Inbox {
    pub rows: Vec<Row>,
    pub warnings: Vec<String>,
}

#[derive(Default)]
pub enum Support {
    #[default]
    Checking,
    Failed,
    Known(Value),
}

impl Support {
    pub async fn probe(client: &impl OrcaClient) -> Self {
        match client.call(&["agent-context"], None).await {
            Ok(schema) if schema["commands"].is_array() => Self::Known(schema),
            _ => Self::Failed,
        }
    }

    fn has(&self, command: &str, flag: &str) -> bool {
        let Self::Known(schema) = self else {
            return false;
        };
        array(schema, "commands").iter().any(|cmd| {
            field(cmd, "usage").starts_with(&format!("orca {command} "))
                && array(cmd, "flags").iter().any(|f| f == flag)
        })
    }

    pub fn check(&self, row: &Row, action: Action, observe: bool, retry: bool) -> Result<()> {
        let mail = matches!(action, Action::Mail | Action::New);
        if !mail && !matches!(row.target, Target::Chat(_)) {
            return Ok(());
        }
        match self {
            Self::Checking => anyhow::bail!("Checking Orca capabilities, send disabled"),
            Self::Failed => anyhow::bail!("Orca capability lookup failed, send disabled"),
            Self::Known(_) => {}
        }
        if mail {
            ensure!(
                self.has("orchestration send", "body-file")
                    && self.has("orchestration send", "chat"),
                "Orca handoff unavailable"
            );
            ensure!(
                ["ORCA_AGENT_SESSION_ID", "ORCA_TERMINAL_HANDLE"]
                    .iter()
                    .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty())),
                "Handoff requires an Orca caller, unavailable from an ordinary shell"
            );
        } else {
            ensure!(
                self.has("agent send", "text-file"),
                "Orca lacks agent send --text-file for stdin, no message sent"
            );
            ensure!(
                action != Action::Now || self.has("agent send", "now"),
                "Orca lacks --now"
            );
            ensure!(
                !observe || self.has("agent wait", "timeout"),
                "Orca lacks agent wait --timeout"
            );
        }
        ensure!(!retry || self.can_retry(row, action), "Retry unsupported");
        Ok(())
    }

    pub fn can_retry(&self, row: &Row, action: Action) -> bool {
        if matches!(row.target, Target::Item(_)) {
            return false;
        }
        let command = match action {
            Action::New | Action::Mail => "orchestration send",
            _ if matches!(row.target, Target::Gate(_)) => "orchestration gate-resolve",
            _ => "agent send",
        };
        self.has(command, "retry-request")
    }
}
pub async fn bots(client: &impl OrcaClient) -> Result<Vec<Bot>> {
    let data = client.call(&["bot", "list"], None).await?;
    Ok(serde_json::from_value(data["bots"].clone())?)
}
pub async fn chats(client: &impl OrcaClient, bot: &Bot) -> Result<Vec<Chat>> {
    ensure!(!bot.remote(), "Select its server with --env");
    let data = client
        .call(&["bot", "chats", "--bot", &bot.name, "--all"], None)
        .await?;
    Ok(serde_json::from_value(data["chats"].clone())?)
}
pub async fn inbox(client: &impl OrcaClient, run: Option<&str>) -> Result<Inbox> {
    let mut result = Inbox::default();
    let mut gates = vec!["orchestration", "gate-list", "--full"];
    if let Some(id) = run {
        gates.extend(["--run", id]);
    }
    let (bots, agents, gate) = tokio::join!(
        bots(client),
        client.call(&["agent", "list"], None),
        client.call(&gates, None)
    );
    let agents = agents.unwrap_or_else(|e| {
        result.warnings.push(e.to_string());
        Value::Null
    });
    match gate {
        Ok(g) => {
            for v in array(&g, "gates") {
                if matches!(field(v, "status"), "pending" | "open" | "unresolved") {
                    result.rows.push(Row {
                        bot: Bot {
                            name: "Gate".into(),
                            ..Bot::default()
                        },
                        target: Target::Gate(v.clone()),
                        title: field(v, "question").into(),
                        state: "pending".into(),
                        updated: v["createdAt"].as_u64().unwrap_or_default(),
                        unread: true,
                    });
                }
            }
        }
        Err(e) => result.warnings.push(format!("Gates: {e}")),
    }
    let bots = bots?;
    for bot in &bots {
        let remote = bot.remote();
        let duplicate = bots
            .iter()
            .filter(|b| !b.remote() && b.name == bot.name)
            .count()
            > 1;
        let mut has_chat = false;
        if !remote && !duplicate {
            let (list, items) = tokio::join!(chats(client, bot), items(client, bot));
            match list {
                Ok(list) => {
                    for chat in list {
                        has_chat |= !chat.closed;
                        let agent = array(&agents, "agents").iter().find(|a| {
                            field(a, "orcaSessionId") == chat.id
                                && matches!(field(a, "hostId"), "" | "local")
                        });
                        let state = if chat.closed {
                            "closed"
                        } else {
                            agent.map(|a| field(a, "state")).unwrap_or("idle")
                        };
                        result.rows.push(Row {
                            bot: bot.clone(),
                            title: chat.title.clone().unwrap_or_else(|| chat.id.clone()),
                            state: state.into(),
                            updated: chat.last_activity_at,
                            unread: chat.unread,
                            target: Target::Chat(chat),
                        });
                    }
                }
                Err(e) => result.warnings.push(format!("{}: {e}", bot.name)),
            }
            match items {
                Ok(mut rows) => result.rows.append(&mut rows),
                Err(e) => result.warnings.push(format!("{}: {e}", bot.name)),
            }
        }
        if !has_chat {
            let title = if remote {
                format!(
                    "{} @ {}",
                    bot.name,
                    bot.server.as_ref().or(bot.client.as_ref()).unwrap()
                )
            } else {
                bot.name.clone()
            };
            result.rows.push(Row {
                bot: bot.clone(),
                title,
                state: if remote {
                    "server"
                } else if duplicate {
                    "ambiguous"
                } else {
                    "new"
                }
                .into(),
                updated: 0,
                unread: false,
                target: Target::Bot,
            });
        }
    }
    result.rows.sort_by_key(Row::priority);
    Ok(result)
}

async fn items(client: &impl OrcaClient, bot: &Bot) -> Result<Vec<Row>> {
    let mut rows = vec![];
    let mut cursor = String::new();
    loop {
        let mut args = vec![
            "bot", "item", "list", "--bot", &bot.name, "--all", "--limit", "100",
        ];
        if !cursor.is_empty() {
            args.extend(["--cursor", &cursor]);
        }
        let page = client.call(&args, None).await?;
        for v in array(&page, "items") {
            rows.push(Row {
                bot: bot.clone(),
                title: format!("#{} {}", v["number"], field(v, "title")),
                state: field(v, "status").into(),
                updated: v["lastActivityAt"].as_u64().unwrap_or_default(),
                unread: false,
                target: Target::Item(v.clone()),
            });
        }
        let next = field(&page, "nextCursor");
        if next.is_empty() {
            break;
        }
        ensure!(next != cursor, "Repeated cursor");
        cursor = next.into();
    }
    Ok(rows)
}

pub async fn detail(
    client: &impl OrcaClient,
    target: &Target,
    after: Option<&str>,
) -> Result<Value> {
    match target {
        Target::Chat(c) => {
            client
                .call(&["agent", "read", &session(&c.id), "--limit", "100"], None)
                .await
        }
        Target::Item(v) => {
            let mut args = vec!["bot", "item", "show", field(v, "uid")];
            if let Some(id) = after {
                args.extend(["--after", id]);
            }
            client.call(&args, None).await
        }
        Target::Gate(v) => Ok(v.clone()),
        Target::Bot => Ok(Value::Null),
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Action {
    #[default]
    Send,
    Now,
    New,
    Done,
    Cancel,
    Mail,
}

pub async fn send(
    client: &impl OrcaClient,
    row: &Row,
    action: Action,
    text: &str,
    retry: Option<&str>,
) -> Result<Value> {
    ensure!(!text.trim().is_empty(), "Empty message");
    ensure!(
        !row.bot.remote() && row.state != "ambiguous",
        "Select an unambiguous bot on its own --env"
    );
    let address = format!("bot:{}", row.bot.name);
    let id;
    let mut args;
    let mut body = Some(text);
    if action == Action::New || action == Action::Mail {
        ensure!(
            !row.bot.name.is_empty() && !matches!(row.target, Target::Gate(_)),
            "No bot"
        );
        let chat = if action == Action::New {
            "new"
        } else if let Target::Chat(c) = &row.target {
            ensure!(!c.closed, "Closed");
            &c.id
        } else {
            anyhow::bail!("Select a chat")
        };
        args = vec![
            "orchestration",
            "send",
            "--to",
            &address,
            "--chat",
            chat,
            "--type",
            "handoff",
            "--subject",
            "Orcabots",
            "--body-file",
            "-",
        ];
    } else {
        match &row.target {
            Target::Chat(c) => {
                ensure!(!c.closed, "Closed");
                id = session(&c.id);
                args = vec!["agent", "send", &id, "--text-file", "-"];
                if action == Action::Now {
                    args.push("--now");
                }
            }
            Target::Item(v) => {
                let (verb, flag) = match action {
                    Action::Done => ("done", "--note-file"),
                    Action::Cancel => ("cancel", "--reason-file"),
                    _ => ("comment", "--text-file"),
                };
                args = vec!["bot", "item", verb, field(v, "uid"), flag, "-"];
            }
            Target::Gate(v) => {
                ensure!(
                    v["options"].as_array().is_some_and(|options| options
                        .iter()
                        .any(|o| o.as_str() == Some(text) || o["label"].as_str() == Some(text))),
                    "Only a listed resolution can be passed to Orca"
                );
                args = vec![
                    "orchestration",
                    "gate-resolve",
                    "--id",
                    field(v, "id"),
                    "--resolution",
                    text,
                ];
                body = None;
            }
            Target::Bot => anyhow::bail!("Use new chat"),
        }
    }
    if let Some(request) = retry {
        ensure!(
            !matches!(row.target, Target::Item(_)) || action == Action::New,
            "Item retries unsupported"
        );
        args.extend(["--retry-request", request]);
    }
    client.call(&args, body).await
}
pub async fn wait(client: &impl OrcaClient, id: &str) -> Result<Value> {
    client
        .call(&["agent", "wait", id, "--timeout", "60"], None)
        .await
        .context("agent wait")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fake;
    impl OrcaClient for Fake {
        async fn call(&self, args: &[&str], body: Option<&str>) -> Result<Value> {
            Ok(json!([args, body]))
        }
    }
    #[tokio::test]
    async fn item_commands() {
        let mut row = Row {
            bot: Bot::default(),
            target: Target::Item(json!({"uid":"uid-1"})),
            title: "".into(),
            state: "".into(),
            updated: 0,
            unread: false,
        };
        assert_eq!(
            detail(&Fake, &row.target, Some("e42")).await.unwrap(),
            json!([["bot", "item", "show", "uid-1", "--after", "e42"], null])
        );
        for (action, cmd, flag) in [
            (Action::Send, "comment", "--text-file"),
            (Action::Done, "done", "--note-file"),
            (Action::Cancel, "cancel", "--reason-file"),
        ] {
            assert_eq!(
                send(&Fake, &row, action, "test", None).await.unwrap(),
                json!([["bot", "item", cmd, "uid-1", flag, "-"], "test"])
            );
        }
        row.target = Target::Gate(json!({"id":"g1","options":["accept","reject"]}));
        assert!(
            send(&Fake, &row, Action::Send, "arbitrary", None)
                .await
                .is_err()
        );
        assert_eq!(
            send(&Fake, &row, Action::Send, "accept", Some("r"))
                .await
                .unwrap(),
            json!([
                [
                    "orchestration",
                    "gate-resolve",
                    "--id",
                    "g1",
                    "--resolution",
                    "accept",
                    "--retry-request",
                    "r"
                ],
                null
            ])
        );
    }
    #[tokio::test]
    async fn same_number_on_two_bots_uses_distinct_uids() {
        let mut keys = vec![];
        for (bot, uid) in [("Atlas", "a-1"), ("Beacon", "b-1")] {
            let row = Row {
                bot: Bot {
                    name: bot.into(),
                    ..Default::default()
                },
                target: Target::Item(json!({"uid":uid,"number":1})),
                title: "Shared title".into(),
                state: "needs-you".into(),
                updated: 0,
                unread: true,
            };
            keys.push(row.key());
            assert_eq!(detail(&Fake, &row.target, None).await.unwrap()[0][3], uid);
            for action in [Action::Send, Action::Done, Action::Cancel] {
                let result = send(&Fake, &row, action, "body", None).await.unwrap();
                assert_eq!(result[0][3], uid);
                assert!(
                    send(&Fake, &row, action, "body", Some("retry"))
                        .await
                        .is_err()
                );
            }
        }
        assert_ne!(keys[0], keys[1]);
    }
}
