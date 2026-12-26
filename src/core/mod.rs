//! Shared domain types. Platform code lives in HAL and providers.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Snapshot {
    pub revision: u64,
    pub timestamp: u64, // Unix milliseconds
    pub simulated: bool,
    /// Set only after an in-process, elevated Windows hardware probe.
    #[serde(skip)]
    pub desktop_controls: bool,
    /// Client-side queries that missed their deadline. Absence from one of
    /// these sources is not proof that a physical control has disappeared.
    #[serde(skip)]
    pub deferred: Vec<&'static str>,
    pub device: Device,
    pub motherboard: Board,
    pub cpu: Cpu,
    pub memory: Memory,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub storage: Vec<StorageDevice>,
    pub gpu: Vec<Gpu>,
    pub batteries: Vec<Battery>,
    pub ac_connected: Option<bool>,
    pub controllers: Vec<String>,
    pub sensors: Vec<Sensor>,
    pub capabilities: Vec<Capability>,
    pub profile: Option<String>,
    pub profiles: Vec<String>,
    pub automation: AutomationStatus,
    pub alerts: Vec<String>,
    pub alert_history: Vec<String>,
    pub history: Vec<String>,
    pub service: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Device {
    #[serde(rename = "type")]
    pub kind: String, // laptop, desktop, workstation, mini_pc, generic
    pub vendor: String,
    pub model: String,
    pub os: String,
    pub kernel: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Board {
    pub vendor: String,
    pub model: String,
    pub revision: String,
    pub bios: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Cpu {
    pub model: String,
    pub cores: Option<u32>,
    pub threads: Option<u32>,
    pub temperature_celsius: Option<f64>,
    pub power_watts: Option<f64>,
    pub utilization_percent: Option<f64>,
    pub frequency_mhz: Option<f64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Memory {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<MemoryModule>,
    pub total_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
    pub utilization_percent: Option<f64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MemoryModule {
    pub slot: String,
    /// Zero means an empty slot. None means the firmware didn't report capacity.
    pub size_bytes: Option<u64>,
    pub kind: String,
    pub manufacturer: String,
    pub part_number: String,
    pub ranks: Option<u8>,
    pub speed_mts: Option<u32>,
    pub configured_mts: Option<u32>,
    pub dram_manufacturer: String,
    pub device_width: Option<u8>,
    pub profiles: Vec<MemoryProfile>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MemoryProfile {
    pub name: String,
    pub speed_mts: u32,
    pub voltage_mv: Option<u16>,
    /// Preset CL, tRCD, tRP and tRAS in cycles, never live controller readings.
    pub timings: Vec<u16>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct StorageDevice {
    pub model: String,
    pub size_bytes: Option<u64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Gpu {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_bytes: Option<u64>,
    pub id: String,
    pub model: String,
    pub vendor: String,
    pub state: String,
    pub driver: String,
    pub temperature_celsius: Option<f64>,
    pub power_watts: Option<f64>,
    pub utilization_percent: Option<f64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Battery {
    pub id: String,
    pub model: String,
    pub status: String,
    pub percent: Option<f64>,
    pub health_percent: Option<f64>,
    pub power_watts: Option<f64>,
    pub cycles: Option<u32>,
    pub full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    pub remaining_wh: Option<f64>,
    pub start: Option<u8>,
    pub end: Option<u8>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Sensor {
    pub id: String,
    pub device: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String, // temperature, power, utilization, fan, pump, voltage, ...
    pub unit: String,
    pub source: String,
    pub value: Option<f64>,
    pub status: String, // valid, cached, unavailable, suspended, offline
    pub timestamp: u64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub average: Option<f64>,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Available,
    ReadOnly,
    #[default]
    Unsupported,
    DriverMissing,
    PermissionDenied,
    Unavailable,
    Conflict,
    Unverified,
    Blocked,
    Error,
}
/// The displayable part of a verified temporary charge task. A stopped
/// automatic restore retains the old limits but has no scheduled deadline.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChargeRestore {
    pub start: Option<u8>,
    pub end: u8,
    pub deadline_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Capability {
    pub id: String,
    pub device: String,
    pub controller: String,
    pub kind: String,
    pub source: String,
    pub status: Status,
    pub readable: bool,
    pub writable: bool,
    pub verified: bool,
    pub current: Value,
    pub default: Value,
    pub choices: Vec<String>,
    /// Optional display names. Only the original choice keys identify writes.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub choice_labels: std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charge_restore: Option<ChargeRestore>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub step: Option<i64>,
    pub unit: String,
    pub condition: String,
    pub persistence: String,
    pub reboot: bool,
    pub restorable: bool,
    pub updated_at: u64,
}

impl Capability {
    /// Only inventory information can outlive a failed hardware query.
    pub(crate) fn unavailable(&self, reason: &str) -> Self {
        Self {
            id: self.id.clone(),
            kind: self.kind.clone(),
            controller: self.controller.clone(),
            device: self.device.clone(),
            source: self.source.clone(),
            unit: self.unit.clone(),
            status: Status::Unavailable,
            condition: reason.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AutomationStatus {
    pub enabled: bool,
    pub paused: bool,
    pub active_rule: Option<String>,
    pub rules: Vec<String>,
    pub override_until: Option<u64>,
    /// Use this revision from the start of a rule edit, not the last poll.
    pub config_revision: u64,
    pub config_error: Option<String>,
    pub automatic_profiles: Vec<String>,
    pub rule_details: Vec<RuleStatus>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RuleStatus {
    pub rule: policy::Rule,
    pub error: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub kind: String,
    pub device: Option<String>,
    pub value: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Status,
    Probe,
    GpuProcesses,
    /// Only used when confirming a Lenovo BIOS graphics transition.
    FirmwareGraphics {
        change: Change,
    },
    Set {
        change: Change,
    },
    ProfileApply {
        name: String,
    },
    ProfileShow {
        name: String,
    },
    ProfileImport {
        toml: String,
    },
    /// An interactive editor binds its draft to the configuration it opened.
    ProfileSave {
        previous: Option<String>,
        toml: String,
        revision: u64,
    },
    ProfileDelete {
        name: String,
    },
    Automation {
        command: String,
    },
    RuleSave {
        previous: Option<String>,
        rule: policy::Rule,
        revision: u64,
    },
    RuleDelete {
        name: String,
        revision: u64,
    },
    AlertTest,
    CurveShow {
        name: String,
    },
}
impl Action {
    pub fn controls_hardware(&self) -> bool {
        matches!(
            self,
            Self::Set { .. } | Self::FirmwareGraphics { .. } | Self::ProfileApply { .. }
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema_version: u32,
    pub action: Action,
    pub dry_run: bool,
    pub confirmed: bool,
    /// Local caller preference for the D-Bus header, never an authorization.
    #[cfg(target_os = "linux")]
    #[serde(skip)]
    pub interactive: bool,
    #[serde(default)]
    pub expected_revision: Option<u64>,
}
impl Request {
    pub fn new(action: Action) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            action,
            dry_run: false,
            confirmed: false,
            #[cfg(target_os = "linux")]
            interactive: false,
            expected_revision: None,
        }
    }
}
/// A command can have been accepted without its effect being observable yet.
/// The legacy success bit and process exit code still require verification.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Verified,
    PendingReboot,
    AcceptedWithoutReadback,
    Blocked,
    Uncertain,
    Failed,
}

impl Outcome {
    pub fn is_pending(self) -> bool {
        matches!(self, Self::PendingReboot | Self::AcceptedWithoutReadback)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Response {
    pub schema_version: u32,
    pub success: bool,
    pub code: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    pub message: String,
    pub snapshot: Option<Snapshot>,
    pub data: Value,
}
impl Response {
    pub fn outcome(&self) -> Outcome {
        self.outcome.unwrap_or(match self.code {
            0 => Outcome::Verified,
            7 => Outcome::PendingReboot,
            2 | 3 | 4 | 6 | 11 => Outcome::Blocked,
            9 | 10 | 12 => Outcome::Uncertain,
            _ => Outcome::Failed,
        })
    }

    pub fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            success: code == 0,
            code,
            outcome: None,
            message: message.into(),
            snapshot: None,
            data: Value::Null,
        }
    }
}
#[derive(Clone, Debug, thiserror::Error)]
#[error("{message}")]
pub struct Failure {
    pub code: u8,
    pub message: String,
}
impl Failure {
    pub fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}
pub trait Provider: Send {
    /// Replace the settings used by the next probe without writing hardware.
    fn set_cooling(&mut self, _: std::sync::Arc<policy::Cooling>) {}
    fn probe(&mut self) -> Result<Snapshot, Failure>;
    /// Opaque pack identity for validating a saved temporary charge operation.
    /// Never serialize this into a public snapshot or IPC response.
    fn battery_identity(&mut self, _: &Capability) -> Result<String, Failure> {
        Err(Failure::new(3, "Battery identity unavailable"))
    }
    /// Start a temporary charge only after the recovery record is durable.
    /// Unlike restoration and regular threshold changes, this requires AC.
    fn begin_full(&mut self, _: &Capability, _: &Value) -> Result<(), Failure> {
        Err(Failure::new(3, "Temporary charging unavailable"))
    }
    /// Check topology and GPU users on demand. Ordinary monitoring must not wake a GPU.
    fn check_gpu(&mut self, _: &Capability, _: &Value) -> Result<(), Failure> {
        Err(Failure::new(3, "No native graphics control available"))
    }
    fn verify_gpu_route(&mut self, _: &Capability) -> Result<(), Failure> {
        Err(Failure::new(12, "Cannot verify the active display route"))
    }
    fn gpu_processes(&mut self) -> Result<Value, Failure> {
        Err(Failure::new(3, "GPU process enumeration unavailable"))
    }
    fn write(&mut self, capability: &Capability, value: &Value) -> Result<(), Failure>;
}
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// A desktop board is identified by the baseboard fields, not the system
/// integrator's name, a graphics card or a ROG Strix laptop product string.
pub fn strix(state: &Snapshot) -> bool {
    if !matches!(
        state.device.kind.as_str(),
        "desktop" | "generic" | "workstation"
    ) {
        return false;
    }
    let b = &state.motherboard;
    let vendor = b.vendor.trim().to_ascii_uppercase();
    if !matches!(
        vendor.as_str(),
        "ASUSTEK COMPUTER INC." | "ASUSTEK COMPUTER INC" | "ASUS" | "ASUSTEK"
    ) {
        return false;
    }
    let model = b.model.to_ascii_uppercase();
    let mut words = model.split_ascii_whitespace();
    let (Some("ROG"), Some("STRIX"), Some(part), Some("GAMING")) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return false;
    };
    let Some((chipset, variant)) = part.split_once('-') else {
        return false;
    };
    let Some(number) = chipset.strip_prefix(['A', 'B', 'H', 'X', 'Z']) else {
        return false;
    };
    let number = number.strip_suffix('E').unwrap_or(number);
    number.len() == 3
        && number.bytes().all(|v| v.is_ascii_digit())
        && (1..=3).contains(&variant.len())
        && variant.bytes().all(|v| v.is_ascii_uppercase())
        && model.len() <= 96
        && !model.contains(char::is_control)
}

pub mod alerts;
pub mod control;
pub mod cooling;
pub mod guidance;
pub mod policy;
pub mod profile;
pub mod safety;
