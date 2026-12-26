//! The wire format allows arbitrary JSON. Hardware operations do not.
//! Decode once after resolving aliases such as "default" and "on".
use super::Failure;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsMode {
    Eco,
    Hybrid,
    Discrete,
    Auto,
}

impl GraphicsMode {
    #[cfg(any(feature = "desktop", feature = "snapshot", test))]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eco => "eco",
            Self::Hybrid => "hybrid",
            Self::Discrete => "discrete",
            Self::Auto => "auto",
        }
    }

    pub fn target(self, ac: Option<bool>) -> Result<Self, Failure> {
        match (self, ac) {
            (Self::Auto, Some(true)) => Ok(Self::Hybrid),
            (Self::Auto, Some(false)) => Ok(Self::Eco),
            (Self::Auto, None) => Err(Failure::new(6, "Cannot verify the current power source")),
            (mode, _) => Ok(mode),
        }
    }
}

// A single mapping for both the protocol names and the provider payloads.
macro_rules! channels {
    ($($key:literal => $name:ident($ty:ty)),+ $(,)?) => {
        #[derive(Debug, Clone, PartialEq)]
        pub enum Control { $($name($ty)),+ }

        impl Control {
            pub(crate) fn supports(kind: &str) -> bool {
                matches!(kind, $($key)|+)
            }

            pub(super) fn decode(kind: &str, value: Value) -> Result<Self, Failure> {
                // A unit enum also accepts an externally tagged object in
                // serde. The protocol has only scalar values and threshold pairs.
                if value.is_object() {
                    return Err(Failure::new(2, "Value outside supported range or choices"));
                }
                match kind {
                    $($key => serde_json::from_value(value).map(Self::$name),)+
                    _ => return Err(Failure::new(3, "Unsupported control channel")),
                }.map_err(|_| Failure::new(2, "Value outside supported range or choices"))
            }

            pub fn value(&self) -> Value {
                match self { $(Self::$name(value) => json!(value)),+ }
            }
        }
    };
}

channels! {
    "gpu_switch" => Graphics(GraphicsMode),
    "cpu_power_limit" => CpuPower(i64),
    "gpu_power_limit" => GpuPower(i64),
    "gpu_temperature_target" => GpuTemperature(i64),
    "cpu_boost" => CpuBoost(bool),
    "performance_profile" => Performance(String),
    "thermal_profile" => Thermal(String),
    "battery_charge_limit" => ChargeLimit(u8),
    "battery_charge_threshold" => ChargeThresholds([u8; 2]),
    "battery_pause" => PauseCharge(bool),
    "battery_full" => FullCharge(bool),
    "fan_curve" => FanCurve(String),
    "fan_mode" => FanMode(String),
    "pump_mode" => PumpMode(String),
    "firmware" => Firmware(String),
    "keyboard_backlight" => Backlight(i64),
    "keyboard_thinklight" => ThinkLight(bool),
    "rgb_color" => Color(String),
    "rgb_effect" => Effect(String),
    "rgb_lightbar" => Lightbar(bool),
    "display_brightness" => Brightness(u8),
    "display_refresh_rate" => RefreshRate(u32),
    "display_mini_led" => MiniLed(u32),
    "display_panel_overdrive" => PanelOverdrive(bool),
    "display_auto_brightness" => AutoBrightness(bool),
    "display_privacy_guard" => PrivacyGuard(bool),
    "trackpoint_scroll" => TrackpointScroll(bool),
    "trackpoint_speed" => TrackpointSpeed(i64),
    "trackpoint_sensitivity" => TrackpointSensitivity(i64),
    "trackpoint_press_to_select" => TrackpointPress(bool),
    "trackpoint" => Trackpoint(bool),
    "touchpad" => Touchpad(bool),
    "boot_sound" => BootSound(bool),
    "mcu_powersave" => McuPowersave(bool),
    "lid_resume" => LidResume(bool),
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controls_reject_malformed_wire_types() {
        for (kind, value) in [
            ("display_brightness", json!("60")),
            ("battery_charge_threshold", json!([40])),
            ("gpu_switch", json!("other")),
            ("gpu_switch", json!({"eco": null})),
            ("display_brightness", json!(256)),
            ("battery_charge_threshold", json!([40, 80, 90])),
            ("trackpoint", json!(1)),
        ] {
            assert_eq!(Control::decode(kind, value).unwrap_err().code, 2);
        }
        let pair = Control::decode("battery_charge_threshold", json!([40, 80])).unwrap();
        assert_eq!(pair, Control::ChargeThresholds([40, 80]));
        assert_eq!(pair.value(), json!([40, 80]));
        assert_eq!(
            GraphicsMode::Auto.target(Some(false)).unwrap(),
            GraphicsMode::Eco
        );
        assert!(GraphicsMode::Auto.target(None).is_err());
    }
}
