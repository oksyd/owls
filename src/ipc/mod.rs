//! One bounded request per invocation. The transport, never the caller,
//! decides which operations the peer may perform.
use crate::core::{Action, Request, Response, SCHEMA_VERSION};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

#[cfg(target_os = "linux")]
#[path = "bus.rs"]
mod platform;
#[cfg(windows)]
#[path = "pipe.rs"]
mod platform;

pub use platform::serve;
pub type Error = Box<dyn std::error::Error + Send + Sync>;
const REQUEST_LIMIT: usize = 128 * 1024;
const RESPONSE_LIMIT: usize = 4 * 1024 * 1024;

pub struct Call {
    pub request: Request,
    pub reply: oneshot::Sender<Response>,
}

fn access(request: &Request) -> Option<&'static str> {
    // A dry run must never expose other users' process names through a query pipe.
    if matches!(request.action, Action::GpuProcesses) {
        return Some("org.owls.control");
    }
    if request.dry_run {
        return None;
    }
    match &request.action {
        Action::Status | Action::Probe | Action::ProfileShow { .. } | Action::CurveShow { .. } => {
            None
        }
        Action::Set { change } if change.kind == "firmware" => Some("org.owls.firmware"),
        Action::FirmwareGraphics { .. } => Some("org.owls.firmware"),
        Action::Automation { .. }
        | Action::RuleSave { .. }
        | Action::RuleDelete { .. }
        | Action::ProfileImport { .. }
        | Action::ProfileSave { .. }
        | Action::ProfileDelete { .. } => Some("org.owls.policy"),
        _ => Some("org.owls.control"),
    }
}

fn decode(raw: &str) -> Result<Request, Box<Response>> {
    if raw.len() > REQUEST_LIMIT {
        return Err(Box::new(Response::new(2, "Request too large")));
    }
    match serde_json::from_str::<Request>(raw) {
        Ok(r) if r.schema_version == SCHEMA_VERSION => Ok(r),
        Ok(_) => Err(Box::new(Response::new(2, "Unsupported protocol version"))),
        Err(_) => Err(Box::new(Response::new(2, "Invalid request"))),
    }
}

fn encode(response: &Response) -> String {
    match serde_json::to_string(response) {
        Ok(raw) if raw.len() <= RESPONSE_LIMIT => raw,
        _ => serde_json::to_string(&Response::new(1, "Response exceeds protocol limits"))
            .unwrap_or_default(),
    }
}

async fn dispatch(queue: &mpsc::Sender<Call>, request: Request) -> Response {
    let (reply, result) = oneshot::channel();
    if queue.try_send(Call { request, reply }).is_err() {
        return Response::new(6, "Service busy");
    }
    match tokio::time::timeout(Duration::from_secs(8), result).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Response::new(5, "Hardware worker unavailable"),
        Err(_) => Response::new(9, "Hardware timeout. Check actual state before retrying."),
    }
}

pub fn session() -> bool {
    std::env::var_os("OWLS_SESSION").as_deref() == Some("1".as_ref())
}

/// Only transport failures return Err. Never replace a service response,
/// protocol error or timeout with a different source of hardware data.
pub async fn call(request: &Request, timeout: Duration) -> Result<Response, Error> {
    let Ok(raw) = serde_json::to_string(request) else {
        return Ok(Response::new(2, "Invalid request"));
    };
    if raw.len() > REQUEST_LIMIT {
        return Ok(Response::new(2, "Request too large"));
    }
    let controls = access(request).is_some();
    #[cfg(target_os = "linux")]
    let (controls, timeout) = if controls && request.interactive && !session() {
        (true, timeout + Duration::from_secs(30))
    } else {
        (false, timeout)
    };
    let result = tokio::time::timeout(timeout, platform::exchange(&raw, controls)).await;
    Ok(match result {
        Err(_) => Response::new(9, "Request timed out. Check status before retrying."),
        Ok(Err(err))
            if err
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied) =>
        {
            Response::new(4, "Access denied")
        }
        Ok(Err(err)) => return Err(err),
        Ok(Ok(raw)) => match serde_json::from_str::<Response>(&raw) {
            Ok(r) if raw.len() <= RESPONSE_LIMIT && r.schema_version == SCHEMA_VERSION => r,
            _ => Response::new(5, "Invalid or incompatible service response"),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn probe_is_read_only_while_writes_require_authorization() {
        assert_eq!(access(&Request::new(Action::Probe)), None);
        let mut procs = Request::new(Action::GpuProcesses);
        assert_eq!(access(&procs), Some("org.owls.control"));
        procs.dry_run = true;
        assert_eq!(access(&procs), Some("org.owls.control"));
        let mut request = Request::new(Action::Automation {
            command: "enable".into(),
        });
        request.confirmed = true;
        assert_eq!(access(&request), Some("org.owls.policy"));
        let mut save = Request::new(Action::ProfileSave {
            previous: None,
            toml: String::new(),
            revision: 1,
        });
        assert_eq!(access(&save), Some("org.owls.policy"));
        save.dry_run = true;
        assert_eq!(access(&save), None);
        let mut rule = Request::new(Action::RuleDelete {
            name: "On battery".into(),
            revision: 1,
        });
        assert_eq!(access(&rule), Some("org.owls.policy"));
        rule.dry_run = true;
        assert_eq!(access(&rule), None);
        request.action = Action::Set {
            change: crate::core::Change {
                kind: "firmware".into(),
                device: None,
                value: true.into(),
            },
        };
        assert_eq!(access(&request), Some("org.owls.firmware"));
        request.action = Action::FirmwareGraphics {
            change: crate::core::Change {
                kind: "gpu_switch".into(),
                device: Some("system".into()),
                value: "discrete".into(),
            },
        };
        assert_eq!(access(&request), Some("org.owls.firmware"));
    }

    #[test]
    fn version_and_identity_are_not_caller_controlled() {
        let mut r = Request::new(Action::AlertTest);
        assert!(access(&r).is_some());
        r.dry_run = true;
        assert!(access(&r).is_none());
        r.schema_version = SCHEMA_VERSION + 1;
        assert!(decode(&serde_json::to_string(&r).unwrap()).is_err());
        r.schema_version = SCHEMA_VERSION;
        let mut payload = serde_json::to_value(r).unwrap();
        payload["admin"] = true.into();
        assert!(decode(&payload.to_string()).is_err());
        assert!(decode(&"x".repeat(REQUEST_LIMIT + 1)).is_err());
    }
}
