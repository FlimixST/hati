use std::io::Cursor;

use pipewire::spa;
use spa::pod::deserialize::PodDeserializer;
use spa::pod::serialize::PodSerializer;
use spa::pod::{Object, Pod, Property, PropertyFlags, Value as SpaValue, ValueArray};
use spa::sys;

pub const VOLUME_MAX: u16 = 500;
pub const CHANNELS_MAX: usize = 64;

/// Converts a UI percentage (0..=VOLUME_MAX) to PipeWire cubic linear gain.
pub fn percent_to_linear(percent: u16) -> f32 {
    let clamped = percent.min(VOLUME_MAX);
    let fraction = f32::from(clamped) / 100.0;
    fraction * fraction * fraction
}

/// Converts a PipeWire cubic linear gain to a UI percentage (0..=VOLUME_MAX).
pub fn linear_to_percent(linear: f32) -> Option<u16> {
    if !linear.is_finite() {
        return None;
    }
    let pct = f64::from(linear.max(0.0)).cbrt() * 100.0;
    Some(pct.min(f64::from(VOLUME_MAX)).round() as u16)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ParsedProps {
    pub has_mute: bool,
    pub muted: bool,
    pub has_vol: bool,
    pub max_vol: f32,
}

#[derive(Debug)]
pub struct ParsedRoute {
    pub index: i32,
    pub device: i32,
    pub props: Object,
}

pub fn deserialize_object(pod: &Pod) -> Option<Object> {
    match PodDeserializer::deserialize_from::<SpaValue>(pod.as_bytes()) {
        Ok((_, SpaValue::Object(obj))) => Some(obj),
        _ => None,
    }
}

/// Parses SPA `Props` for mute and volume while preserving relative L/R channel gains at 0%.
pub fn parse_props_object(obj: &Object, channel_gains: &mut Vec<f32>) -> ParsedProps {
    let mut out = ParsedProps::default();
    for prop in &obj.properties {
        match prop.key {
            sys::SPA_PROP_mute => {
                if let SpaValue::Bool(m) = prop.value {
                    out.has_mute = true;
                    out.muted = m;
                }
            }
            sys::SPA_PROP_channelVolumes => {
                if let SpaValue::ValueArray(ValueArray::Float(ref vols)) = prop.value
                    && !vols.is_empty()
                    && vols.len() <= CHANNELS_MAX
                {
                    let mut peak = 0.0f32;
                    let mut valid = true;
                    for &v in vols {
                        if !v.is_finite() || v < 0.0 {
                            valid = false;
                            break;
                        }
                        if v > peak {
                            peak = v;
                        }
                    }
                    if valid {
                        // Keep the last nonzero balance so lowering to zero does not reset it.
                        if peak > 0.0 || vols.len() != channel_gains.len() {
                            channel_gains.clear();
                            for &v in vols {
                                channel_gains.push(if peak > 0.0 { v / peak } else { 1.0 });
                            }
                        }
                        out.has_vol = true;
                        out.max_vol = peak;
                    }
                }
            }
            sys::SPA_PROP_volume if !out.has_vol => {
                if let SpaValue::Float(v) = prop.value {
                    out.has_vol = true;
                    out.max_vol = v;
                }
            }
            _ => {}
        }
    }
    out
}

pub fn parse_route_object(obj: &Object) -> Option<ParsedRoute> {
    let mut index = -1i32;
    let mut device = -1i32;
    let mut props: Option<Object> = None;

    for prop in &obj.properties {
        match prop.key {
            sys::SPA_PARAM_ROUTE_index => {
                if let SpaValue::Int(v) = prop.value {
                    index = v;
                }
            }
            sys::SPA_PARAM_ROUTE_device => {
                if let SpaValue::Int(v) = prop.value {
                    device = v;
                }
            }
            sys::SPA_PARAM_ROUTE_props => {
                if let SpaValue::Object(ref inner) = prop.value {
                    props = Some(inner.clone());
                }
            }
            _ => {}
        }
    }

    if index < 0 || device < 0 {
        return None;
    }
    Some(ParsedRoute {
        index,
        device,
        props: props?,
    })
}

pub fn build_mute_property(muted: bool) -> Property {
    Property {
        key: sys::SPA_PROP_mute,
        flags: PropertyFlags::empty(),
        value: SpaValue::Bool(muted),
    }
}

pub fn build_volume_property(channel_gains: &[f32], linear: f32) -> Property {
    if channel_gains.is_empty() {
        Property {
            key: sys::SPA_PROP_volume,
            flags: PropertyFlags::empty(),
            value: SpaValue::Float(linear),
        }
    } else {
        let volumes: Vec<f32> = channel_gains.iter().map(|g| g * linear).collect();
        Property {
            key: sys::SPA_PROP_channelVolumes,
            flags: PropertyFlags::empty(),
            value: SpaValue::ValueArray(ValueArray::Float(volumes)),
        }
    }
}

pub fn build_props_object(property: Property) -> Object {
    Object {
        type_: sys::SPA_TYPE_OBJECT_Props,
        id: sys::SPA_PARAM_Props,
        properties: vec![property],
    }
}

pub fn build_route_pod_value(index: i32, device: i32, props_obj: Object) -> SpaValue {
    SpaValue::Object(Object {
        type_: sys::SPA_TYPE_OBJECT_ParamRoute,
        id: sys::SPA_PARAM_Route,
        properties: vec![
            Property {
                key: sys::SPA_PARAM_ROUTE_index,
                flags: PropertyFlags::empty(),
                value: SpaValue::Int(index),
            },
            Property {
                key: sys::SPA_PARAM_ROUTE_device,
                flags: PropertyFlags::empty(),
                value: SpaValue::Int(device),
            },
            Property {
                key: sys::SPA_PARAM_ROUTE_props,
                flags: PropertyFlags::empty(),
                value: SpaValue::Object(props_obj),
            },
            Property {
                key: sys::SPA_PARAM_ROUTE_save,
                flags: PropertyFlags::empty(),
                value: SpaValue::Bool(true),
            },
        ],
    })
}

pub fn serialize_pod(value: &SpaValue) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(256);
    PodSerializer::serialize(Cursor::new(&mut buf), value).ok()?;
    Some(buf)
}

pub fn default_metadata_key(is_sink: bool) -> &'static str {
    if is_sink {
        "default.configured.audio.sink"
    } else {
        "default.configured.audio.source"
    }
}

pub fn default_metadata_json(name: &str) -> String {
    serde_json::json!({ "name": name }).to_string()
}

pub fn parse_default_metadata_name(raw: Option<&str>) -> Option<Option<String>> {
    match raw {
        None => Some(None),
        Some(text) => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .map(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_volume_round_trips_percent() {
        for pct in [0u16, 1, 25, 50, 75, 100, 150] {
            let linear = percent_to_linear(pct);
            assert_eq!(linear_to_percent(linear), Some(pct));
        }
        assert_eq!(linear_to_percent(f32::NAN), None);
    }

    #[test]
    fn channel_balance_is_preserved_at_zero_volume() {
        let mut gains = Vec::new();
        let stereo_balance = build_props_object(Property {
            key: sys::SPA_PROP_channelVolumes,
            flags: PropertyFlags::empty(),
            value: SpaValue::ValueArray(ValueArray::Float(vec![0.4, 0.8])),
        });
        let parsed = parse_props_object(&stereo_balance, &mut gains);
        assert!(parsed.has_vol);
        assert!((parsed.max_vol - 0.8).abs() < 1e-6);
        assert_eq!(gains.len(), 2);
        assert!((gains[0] - 0.5).abs() < 1e-6);
        assert!((gains[1] - 1.0).abs() < 1e-6);

        let zero_vol = build_props_object(Property {
            key: sys::SPA_PROP_channelVolumes,
            flags: PropertyFlags::empty(),
            value: SpaValue::ValueArray(ValueArray::Float(vec![0.0, 0.0])),
        });
        let parsed_zero = parse_props_object(&zero_vol, &mut gains);
        assert!(parsed_zero.has_vol);
        assert_eq!(parsed_zero.max_vol, 0.0);
        // L/R balance stays intact when volume drops to 0%.
        assert!((gains[0] - 0.5).abs() < 1e-6);
        assert!((gains[1] - 1.0).abs() < 1e-6);

        let prop = build_volume_property(&gains, 0.6);
        match prop.value {
            SpaValue::ValueArray(ValueArray::Float(vols)) => {
                assert!((vols[0] - 0.3).abs() < 1e-6);
                assert!((vols[1] - 0.6).abs() < 1e-6);
            }
            other => panic!("unexpected property value: {other:?}"),
        }
    }

    #[test]
    fn route_pod_round_trips_with_save_flag() {
        let props = build_props_object(build_mute_property(true));
        let route_val = build_route_pod_value(2, 5, props);
        let bytes = serialize_pod(&route_val).expect("serialize route");
        let pod = Pod::from_bytes(&bytes).expect("pod");
        let obj = deserialize_object(pod).expect("deserialize");
        let parsed = parse_route_object(&obj).expect("parse route");
        assert_eq!(parsed.index, 2);
        assert_eq!(parsed.device, 5);
        let has_save = obj
            .properties
            .iter()
            .any(|p| p.key == sys::SPA_PARAM_ROUTE_save && matches!(p.value, SpaValue::Bool(true)));
        assert!(has_save);
    }
}
