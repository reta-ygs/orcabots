use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;
use std::{env, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

pub trait OrcaClient: Sync {
    fn call(&self, args: &[&str], body: Option<&str>)
    -> impl Future<Output = Result<Value>> + Send;
}

#[derive(Clone)]
pub struct Process {
    bin: String,
    pub environment: String,
}

fn setting(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.is_empty())
}

impl Process {
    pub fn new(bin: Option<String>, environment: Option<String>) -> Self {
        let prefix = setting("ORCA_CLI_COMMAND").unwrap_or_else(|| "orca".into());
        let bin = bin
            .or_else(|| setting(&format!("{prefix}_CLI_COMMAND")))
            .or_else(|| setting("ORCA_CLI_COMMAND"))
            .unwrap_or_else(|| "orca".into());
        let bin = if bin.contains('/') {
            std::path::absolute(&bin)
                .map(|p| p.display().to_string())
                .unwrap_or(bin)
        } else {
            bin
        };
        Self {
            bin,
            environment: environment
                .or_else(|| setting(&format!("{prefix}_ENVIRONMENT")))
                .or_else(|| setting("ORCA_ENVIRONMENT"))
                .unwrap_or_else(|| "local".into()),
        }
    }

    fn spawn(&self, bin: &str, args: &[&str]) -> std::io::Result<tokio::process::Child> {
        Command::new(bin)
            .current_dir("/")
            .args(args)
            .args(["--environment", &self.environment, "--json"])
            .env_remove("ORCA_PAIRING_CODE")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    }
}

#[derive(Deserialize)]
struct Envelope {
    ok: bool,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    error: Value,
    #[serde(rename = "requestId")]
    request: Option<String>,
}

#[derive(Debug)]
pub struct Unknown {
    pub request: Option<String>,
    pub reason: String,
}
impl std::fmt::Display for Unknown {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "Delivery unknown, check history before sending again: {}",
            self.reason
        )?;
        if let Some(id) = &self.request {
            write!(f, " • --retry-request {id}")?;
        }
        Ok(())
    }
}
impl std::error::Error for Unknown {}

pub fn receipt(v: &Value) -> Option<&str> {
    [
        "/requestId",
        "/data/requestId",
        "/receipt/requestId",
        "/send/requestId",
    ]
    .iter()
    .find_map(|p| v.pointer(p)?.as_str().filter(|s| !s.trim().is_empty()))
}

impl OrcaClient for Process {
    async fn call(&self, args: &[&str], body: Option<&str>) -> Result<Value> {
        let child = match self.spawn(&self.bin, args) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.bin == "orca" => {
                self.spawn("orca-ide", args)?
            }
            r => r?,
        };
        let timeout = if args.starts_with(&["agent", "wait"]) {
            75
        } else {
            30
        };
        receive(child, args, body, Duration::from_secs(timeout)).await
    }
}

async fn receive(
    mut child: tokio::process::Child,
    args: &[&str],
    body: Option<&str>,
    timeout: Duration,
) -> Result<Value> {
    let write_operation = body.is_some() || args.starts_with(&["orchestration", "gate-resolve"]);
    let retryable = write_operation && !args.starts_with(&["bot", "item"]);
    let failure = |error: anyhow::Error| transport_failure(write_operation, error);
    let (written, out) = tokio::time::timeout(timeout, async move {
        let mut input = child.stdin.take().unwrap();
        let write = async move {
            if let Some(text) = body {
                input.write_all(text.as_bytes()).await?;
            }
            drop(input);
            Ok::<_, std::io::Error>(())
        };
        tokio::join!(write, child.wait_with_output())
    })
    .await
    .map_err(|e| failure(e.into()))?;
    let out = out.map_err(|e| failure(e.into()))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if args == ["agent-context"] && out.status.success() {
        return Ok(serde_json::from_slice(&out.stdout)?);
    }
    let env: Envelope = serde_json::from_slice(&out.stdout)
        .with_context(|| format!("Orca {} {stderr}", out.status))
        .map_err(failure)?;
    let accepted = out.status.success()
        && env.ok
        && written.is_ok()
        && (!write_operation || env.result.is_object())
        && (!args.starts_with(&["agent", "send"])
            || receipt(&env.result).is_some()
            || env.request.as_ref().is_some_and(|id| !id.trim().is_empty()));
    decode(env, accepted, write_operation, retryable, &stderr)
}

fn transport_failure(write: bool, error: anyhow::Error) -> anyhow::Error {
    if write {
        Unknown {
            request: None,
            reason: format!("{error:#}"),
        }
        .into()
    } else {
        error
    }
}

fn decode(
    env: Envelope,
    accepted: bool,
    write: bool,
    retryable: bool,
    stderr: &str,
) -> Result<Value> {
    if !accepted {
        let message = env.error["message"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| format!("Orca failed {} {stderr}", env.result));
        let rejected = !env.ok
            && (env.error["data"]["effectsApplied"] == false
                || matches!(
                    env.error["code"].as_str(),
                    Some("invalid_argument" | "permission_denied" | "not_found" | "unauthorized")
                ));
        if write && !rejected {
            let request = receipt(&env.error)
                .or(env.request.as_deref())
                .or_else(|| receipt(&env.result))
                .filter(|s| retryable && !s.trim().is_empty())
                .map(String::from);
            return Err(Unknown {
                request,
                reason: message,
            }
            .into());
        }
        bail!("{message}")
    }
    let mut result = env.result;
    if let Some(id) = env.request
        && result.is_object()
        && receipt(&result).is_none()
    {
        result["requestId"] = id.into();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn stalled_child_has_unknown_outcome() {
        let child = Command::new("sleep")
            .arg("5")
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let err = receive(
            child,
            &["agent", "send"],
            Some("body"),
            Duration::from_millis(10),
        )
        .await
        .unwrap_err();
        assert!(err.downcast_ref::<Unknown>().unwrap().request.is_none());
    }

    #[test]
    fn lost_write_is_unknown_but_read_failure_is_not() {
        for write in [false, true] {
            let failure = transport_failure(
                write,
                std::io::Error::from(std::io::ErrorKind::TimedOut).into(),
            );
            assert_eq!(failure.is::<Unknown>(), write);
        }
        let env =
            serde_json::from_str(r#"{"ok":false,"error":{"data":{"requestId":"item-receipt"}}}"#)
                .unwrap();
        let error = decode(env, false, true, false, "").unwrap_err();
        assert!(error.downcast_ref::<Unknown>().unwrap().request.is_none());
        assert!(!error.to_string().contains("--retry-request"));
    }
}
