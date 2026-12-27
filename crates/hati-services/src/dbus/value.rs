use std::str::FromStr;

use zbus::message::Message;
use zbus::zvariant::{
    Array, Dict, ObjectPath, Signature, Str, Structure, StructureBuilder, Value as ZValue,
};

use super::DbusError;

pub const MAX_VARIANT_DEPTH: u32 = 64;

/// Pure-Rust representation of a D-Bus wire value.
#[derive(Debug, Clone, PartialEq)]
pub enum DbusValue {
    Bool(bool),
    Byte(u8),
    Int16(i16),
    Uint16(u16),
    Int32(i32),
    Uint32(u32),
    Int64(i64),
    Uint64(u64),
    Double(f64),
    String(String),
    ObjectPath(String),
    Signature(String),
    Bytes(Vec<u8>),
    Array(Vec<DbusValue>),
    Dict(Vec<(DbusValue, DbusValue)>),
    Struct(Vec<DbusValue>),
    Variant(Box<DbusValue>),
}

/// Encoded D-Bus message body ready to pass to a zbus message builder.
pub(crate) enum BodyPayload {
    Empty,
    Fields(Structure<'static>),
}

impl BodyPayload {
    pub(crate) fn from_values(values: Vec<ZValue<'static>>) -> Result<Self, DbusError> {
        if values.is_empty() {
            return Ok(Self::Empty);
        }
        let mut builder = StructureBuilder::new();
        for val in values {
            builder.push_value(val);
        }
        let structure = builder
            .build()
            .map_err(|e| DbusError::Codec(e.to_string()))?;
        Ok(Self::Fields(structure))
    }

    pub(crate) fn build_message(
        self,
        builder: zbus::message::Builder<'_>,
    ) -> zbus::Result<Message> {
        match self {
            Self::Empty => builder.build(&()),
            Self::Fields(structure) => builder.build(&structure),
        }
    }
}

/// Wraps an argument signature list in `(...)` so a single struct argument is not flattened.
pub fn argument_signature(signature: &str) -> Result<Signature, DbusError> {
    if signature.is_empty() {
        return Ok(Signature::Unit);
    }
    Signature::from_str(&format!("({signature})")).map_err(|_| DbusError::BadSignature)
}

pub fn decode_message_body(msg: &Message) -> Result<Vec<DbusValue>, DbusError> {
    let body = msg.body();
    if body.is_empty() {
        return Ok(Vec::new());
    }

    let fields: Vec<ZValue<'_>> = match body.deserialize::<Structure<'_>>() {
        Ok(st) => st.into_fields(),
        Err(_) => {
            let single = body
                .deserialize::<ZValue<'_>>()
                .map_err(|err| DbusError::Codec(err.to_string()))?;
            vec![single]
        }
    };

    let mut out = Vec::with_capacity(fields.len());
    for val in &fields {
        out.push(DbusValue::from_zvalue(val)?);
    }
    Ok(out)
}

impl DbusValue {
    pub fn from_zvalue(value: &ZValue<'_>) -> Result<Self, DbusError> {
        from_zvalue_depth(value, 0)
    }

    pub fn to_zvalue_untyped(&self) -> Result<ZValue<'static>, DbusError> {
        to_zvalue_untyped_depth(self, 0)
    }

    pub fn to_zvalue_typed(&self, signature: &str) -> Result<ZValue<'static>, DbusError> {
        encode_single_depth(signature, self, 0)
    }
}

pub(crate) fn encode_untyped_args(args: &[DbusValue]) -> Result<BodyPayload, DbusError> {
    if args.is_empty() {
        return Ok(BodyPayload::Empty);
    }
    let mut values = Vec::with_capacity(args.len());
    for arg in args {
        values.push(arg.to_zvalue_untyped()?);
    }
    BodyPayload::from_values(values)
}

pub(crate) fn encode_typed_args(
    signature: &str,
    args: &[DbusValue],
) -> Result<BodyPayload, DbusError> {
    let Signature::Structure(fields) = argument_signature(signature)? else {
        return Ok(BodyPayload::Empty);
    };
    if args.len() < fields.len() {
        return Err(DbusError::InvalidArgument(
            "not enough arguments for signature".to_string(),
        ));
    }
    let mut values = Vec::with_capacity(fields.len());
    for (sig, val) in fields.iter().zip(args.iter()) {
        values.push(encode_type(sig, val, 0)?);
    }
    BodyPayload::from_values(values)
}

pub(crate) fn encode_single(
    signature: &str,
    val: &DbusValue,
) -> Result<ZValue<'static>, DbusError> {
    encode_single_depth(signature, val, 0)
}

fn from_zvalue_depth(value: &ZValue<'_>, depth: u32) -> Result<DbusValue, DbusError> {
    if depth > MAX_VARIANT_DEPTH {
        return Err(DbusError::TooDeep);
    }
    match value {
        ZValue::Value(inner) => Ok(DbusValue::Variant(Box::new(from_zvalue_depth(
            inner,
            depth + 1,
        )?))),
        ZValue::Bool(b) => Ok(DbusValue::Bool(*b)),
        ZValue::U8(n) => Ok(DbusValue::Byte(*n)),
        ZValue::I16(n) => Ok(DbusValue::Int16(*n)),
        ZValue::U16(n) => Ok(DbusValue::Uint16(*n)),
        ZValue::I32(n) => Ok(DbusValue::Int32(*n)),
        ZValue::U32(n) => Ok(DbusValue::Uint32(*n)),
        ZValue::I64(n) => Ok(DbusValue::Int64(*n)),
        ZValue::U64(n) => Ok(DbusValue::Uint64(*n)),
        ZValue::F64(n) => Ok(DbusValue::Double(*n)),
        ZValue::Str(s) => Ok(DbusValue::String(s.to_string())),
        ZValue::ObjectPath(p) => Ok(DbusValue::ObjectPath(p.to_string())),
        ZValue::Signature(sig) => Ok(DbusValue::Signature(sig.to_string())),
        ZValue::Fd(_) => Err(DbusError::Codec(
            "unix fd values are unsupported".to_string(),
        )),
        ZValue::Array(arr) => {
            if *arr.element_signature() == Signature::U8 {
                let mut bytes = Vec::with_capacity(arr.len());
                for elem in arr.iter() {
                    if let ZValue::U8(b) = elem {
                        bytes.push(*b);
                    }
                }
                Ok(DbusValue::Bytes(bytes))
            } else {
                let mut items = Vec::with_capacity(arr.len());
                for elem in arr.iter() {
                    items.push(from_zvalue_depth(elem, depth + 1)?);
                }
                Ok(DbusValue::Array(items))
            }
        }
        ZValue::Dict(dict) => {
            let mut entries = Vec::new();
            for (k, v) in dict.iter() {
                entries.push((
                    from_zvalue_depth(k, depth + 1)?,
                    from_zvalue_depth(v, depth + 1)?,
                ));
            }
            Ok(DbusValue::Dict(entries))
        }
        ZValue::Structure(st) => {
            let fields = st.fields();
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                out.push(from_zvalue_depth(f, depth + 1)?);
            }
            Ok(DbusValue::Struct(out))
        }
    }
}

fn to_zvalue_untyped_depth(val: &DbusValue, depth: u32) -> Result<ZValue<'static>, DbusError> {
    if depth > MAX_VARIANT_DEPTH {
        return Err(DbusError::TooDeep);
    }
    match val {
        DbusValue::Bool(b) => Ok(ZValue::Bool(*b)),
        DbusValue::Byte(n) => Ok(ZValue::U8(*n)),
        DbusValue::Int16(n) => Ok(ZValue::I16(*n)),
        DbusValue::Uint16(n) => Ok(ZValue::U16(*n)),
        DbusValue::Int32(n) => Ok(ZValue::I32(*n)),
        DbusValue::Uint32(n) => Ok(ZValue::U32(*n)),
        DbusValue::Int64(n) => Ok(ZValue::I64(*n)),
        DbusValue::Uint64(n) => Ok(ZValue::U64(*n)),
        DbusValue::Double(n) => Ok(ZValue::F64(*n)),
        DbusValue::String(s) => Ok(ZValue::Str(Str::from(s.clone()))),
        DbusValue::ObjectPath(p) => {
            let path = ObjectPath::try_from(p.clone())
                .map_err(|_| DbusError::InvalidArgument("invalid object path".to_string()))?;
            Ok(ZValue::ObjectPath(path))
        }
        DbusValue::Signature(s) => {
            let sig = Signature::from_str(s).map_err(|_| DbusError::BadSignature)?;
            Ok(ZValue::Signature(sig))
        }
        DbusValue::Bytes(bytes) => encode_byte_array(bytes),
        DbusValue::Array(items) => {
            let Some(first) = items.first() else {
                return Err(DbusError::InvalidArgument(
                    "untyped empty array requires a signature".to_string(),
                ));
            };
            let first_z = to_zvalue_untyped_depth(first, depth + 1)?;
            let elem_sig = first_z.value_signature().clone();
            let mut arr = Array::new(&elem_sig);
            arr.append(first_z)
                .map_err(|e| DbusError::Codec(e.to_string()))?;
            for item in &items[1..] {
                arr.append(to_zvalue_untyped_depth(item, depth + 1)?)
                    .map_err(|e| DbusError::Codec(e.to_string()))?;
            }
            Ok(ZValue::Array(arr))
        }
        DbusValue::Dict(entries) => {
            let Some((first_k, first_v)) = entries.first() else {
                return Err(DbusError::InvalidArgument(
                    "untyped empty dict requires a signature".to_string(),
                ));
            };
            let kz = to_zvalue_untyped_depth(first_k, depth + 1)?;
            let vz = to_zvalue_untyped_depth(first_v, depth + 1)?;
            let mut dict = Dict::new(&kz.value_signature().clone(), &vz.value_signature().clone());
            dict.append(kz, vz)
                .map_err(|e| DbusError::Codec(e.to_string()))?;
            for (k, v) in &entries[1..] {
                dict.append(
                    to_zvalue_untyped_depth(k, depth + 1)?,
                    to_zvalue_untyped_depth(v, depth + 1)?,
                )
                .map_err(|e| DbusError::Codec(e.to_string()))?;
            }
            Ok(ZValue::Dict(dict))
        }
        DbusValue::Struct(fields) => {
            let mut builder = StructureBuilder::new();
            for field in fields {
                builder.push_value(to_zvalue_untyped_depth(field, depth + 1)?);
            }
            builder
                .build()
                .map(ZValue::Structure)
                .map_err(|e| DbusError::Codec(e.to_string()))
        }
        DbusValue::Variant(inner) => Ok(ZValue::Value(Box::new(to_zvalue_untyped_depth(
            inner,
            depth + 1,
        )?))),
    }
}

fn encode_single_depth(
    signature: &str,
    val: &DbusValue,
    depth: u32,
) -> Result<ZValue<'static>, DbusError> {
    let Signature::Structure(fields) = argument_signature(signature)? else {
        return Err(DbusError::BadSignature);
    };
    let mut iter = fields.iter();
    let sig = iter.next().ok_or(DbusError::BadSignature)?;
    if iter.next().is_some() {
        return Err(DbusError::BadSignature);
    }
    encode_type(sig, val, depth)
}

fn encode_type(sig: &Signature, val: &DbusValue, depth: u32) -> Result<ZValue<'static>, DbusError> {
    if depth > MAX_VARIANT_DEPTH {
        return Err(DbusError::TooDeep);
    }
    match sig {
        Signature::Array(inner) => {
            if matches!(&**inner, Signature::U8) {
                match val {
                    DbusValue::Bytes(bytes) => return encode_byte_array(bytes),
                    DbusValue::String(s) => return encode_byte_array(s.as_bytes()),
                    _ => {}
                }
            }
            let items: &[DbusValue] = match val {
                DbusValue::Array(items) => items,
                // An empty Luau table `{}` decodes as an empty Dict; treat it as an empty array.
                DbusValue::Dict(entries) if entries.is_empty() => &[],
                _ => return Err(DbusError::InvalidArgument("expected array".to_string())),
            };
            let mut arr = Array::new(inner);
            for item in items {
                arr.append(encode_type(inner, item, depth + 1)?)
                    .map_err(|e| DbusError::Codec(e.to_string()))?;
            }
            Ok(ZValue::Array(arr))
        }
        Signature::Dict { key, value } => {
            let entries: &[(DbusValue, DbusValue)] = match val {
                DbusValue::Dict(entries) => entries,
                DbusValue::Array(items) if items.is_empty() => &[],
                _ => return Err(DbusError::InvalidArgument("expected dict".to_string())),
            };
            let mut dict = Dict::new(key, value);
            for (k, v) in entries {
                dict.append(
                    encode_type(key, k, depth + 1)?,
                    encode_type(value, v, depth + 1)?,
                )
                .map_err(|e| DbusError::Codec(e.to_string()))?;
            }
            Ok(ZValue::Dict(dict))
        }
        Signature::Structure(fields) => {
            let DbusValue::Struct(items) = val else {
                return Err(DbusError::InvalidArgument("expected struct".to_string()));
            };
            if items.len() < fields.len() {
                return Err(DbusError::InvalidArgument(
                    "not enough struct fields".to_string(),
                ));
            }
            let mut builder = StructureBuilder::new();
            for (field_sig, item) in fields.iter().zip(items.iter()) {
                builder.push_value(encode_type(field_sig, item, depth + 1)?);
            }
            builder
                .build()
                .map(ZValue::Structure)
                .map_err(|e| DbusError::Codec(e.to_string()))
        }
        Signature::Variant => {
            let inner = match val {
                DbusValue::Variant(v) => v.as_ref(),
                other => other,
            };
            Ok(ZValue::Value(Box::new(to_zvalue_untyped_depth(
                inner,
                depth + 1,
            )?)))
        }
        _ => encode_basic(sig, val),
    }
}

fn encode_basic(sig: &Signature, val: &DbusValue) -> Result<ZValue<'static>, DbusError> {
    match sig {
        Signature::Bool => match val {
            DbusValue::Bool(b) => Ok(ZValue::Bool(*b)),
            _ => Err(DbusError::InvalidArgument("expected bool".to_string())),
        },
        Signature::Str => match val {
            DbusValue::String(s) => Ok(ZValue::Str(Str::from(s.clone()))),
            _ => Err(DbusError::InvalidArgument("expected string".to_string())),
        },
        Signature::ObjectPath => match val {
            DbusValue::ObjectPath(p) | DbusValue::String(p) => {
                let path = ObjectPath::try_from(p.clone())
                    .map_err(|_| DbusError::InvalidArgument("invalid object path".to_string()))?;
                Ok(ZValue::ObjectPath(path))
            }
            _ => Err(DbusError::InvalidArgument(
                "expected object path".to_string(),
            )),
        },
        Signature::Signature => match val {
            DbusValue::Signature(s) | DbusValue::String(s) => {
                let parsed = Signature::from_str(s).map_err(|_| DbusError::BadSignature)?;
                Ok(ZValue::Signature(parsed))
            }
            _ => Err(DbusError::InvalidArgument("expected signature".to_string())),
        },
        Signature::U8
        | Signature::I16
        | Signature::U16
        | Signature::I32
        | Signature::U32
        | Signature::I64
        | Signature::U64
        | Signature::F64 => encode_number(sig, val),
        _ => Err(DbusError::InvalidArgument(
            "unsupported basic type".to_string(),
        )),
    }
}

fn encode_number(sig: &Signature, val: &DbusValue) -> Result<ZValue<'static>, DbusError> {
    let as_f64 = match val {
        DbusValue::Byte(n) => f64::from(*n),
        DbusValue::Int16(n) => f64::from(*n),
        DbusValue::Uint16(n) => f64::from(*n),
        DbusValue::Int32(n) => f64::from(*n),
        DbusValue::Uint32(n) => f64::from(*n),
        DbusValue::Int64(n) => *n as f64,
        DbusValue::Uint64(n) => *n as f64,
        DbusValue::Double(n) => *n,
        _ => return Err(DbusError::InvalidArgument("expected number".to_string())),
    };
    if !matches!(sig, Signature::F64) && !as_f64.is_finite() {
        return Err(DbusError::InvalidArgument(
            "non-finite integer value".to_string(),
        ));
    }
    Ok(match sig {
        Signature::U8 => ZValue::U8(as_f64.clamp(0.0, f64::from(u8::MAX)) as u8),
        Signature::I16 => {
            ZValue::I16(as_f64.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16)
        }
        Signature::U16 => ZValue::U16(as_f64.clamp(0.0, f64::from(u16::MAX)) as u16),
        Signature::I32 => {
            ZValue::I32(as_f64.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32)
        }
        Signature::U32 => ZValue::U32(as_f64.clamp(0.0, f64::from(u32::MAX)) as u32),
        Signature::I64 => match val {
            DbusValue::Int64(n) => ZValue::I64(*n),
            _ => ZValue::I64(as_f64.clamp(-9007199254740992.0, 9007199254740992.0) as i64),
        },
        Signature::U64 => match val {
            DbusValue::Uint64(n) => ZValue::U64(*n),
            _ => ZValue::U64(as_f64.clamp(0.0, 9007199254740992.0) as u64),
        },
        Signature::F64 => ZValue::F64(as_f64),
        _ => unreachable!(),
    })
}

fn encode_byte_array(bytes: &[u8]) -> Result<ZValue<'static>, DbusError> {
    let mut arr = Array::new(&Signature::U8);
    for &b in bytes {
        arr.append(ZValue::U8(b))
            .map_err(|e| DbusError::Codec(e.to_string()))?;
    }
    Ok(ZValue::Array(arr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_signature_wraps_single_struct_without_flattening() {
        let single = argument_signature("(su)").expect("single struct");
        assert_eq!(single.to_string(), "((su))");

        let multi = argument_signature("(su)a{sv}ai").expect("multi");
        assert_eq!(multi.to_string(), "((su)a{sv}ai)");

        assert_eq!(argument_signature("").expect("empty"), Signature::Unit);
        assert!(matches!(
            argument_signature("(broken"),
            Err(DbusError::BadSignature)
        ));
    }

    #[test]
    fn dbus_value_round_trips_primitives_containers_and_ay_bytes() {
        let args = vec![
            DbusValue::Struct(vec![
                DbusValue::String("x".to_string()),
                DbusValue::Uint32(42),
            ]),
            DbusValue::Dict(vec![(
                DbusValue::String("payload".to_string()),
                DbusValue::Variant(Box::new(DbusValue::Bytes(vec![0, 1, 2, 255]))),
            )]),
            DbusValue::Array(vec![DbusValue::Int32(1), DbusValue::Int32(-2)]),
            DbusValue::ObjectPath("/org/hati/Test".to_string()),
            DbusValue::Bool(true),
        ];

        let BodyPayload::Fields(fields) =
            encode_typed_args("(su)a{sv}aiob", &args).expect("encode")
        else {
            panic!("expected non-empty body");
        };
        assert_eq!(fields.signature().to_string(), "((su)a{sv}aiob)");

        let decoded: Vec<DbusValue> = fields
            .fields()
            .iter()
            .map(|v| DbusValue::from_zvalue(v).expect("decode"))
            .collect();
        assert_eq!(decoded, args);
    }

    #[test]
    fn ay_bytes_encode_and_decode_as_raw_bytes() {
        let raw = vec![0xDE, 0xAD, 0xBE, 0xEF];
        let zval = DbusValue::Bytes(raw.clone())
            .to_zvalue_typed("ay")
            .expect("encode ay");
        assert_eq!(zval.value_signature().to_string(), "ay");
        let decoded = DbusValue::from_zvalue(&zval).expect("decode ay");
        assert_eq!(decoded, DbusValue::Bytes(raw));
    }

    #[test]
    fn variant_depth_limit_rejects_over_64_levels() {
        let mut zval = ZValue::U8(7);
        for _ in 0..=MAX_VARIANT_DEPTH {
            zval = ZValue::Value(Box::new(zval));
        }
        assert!(matches!(
            DbusValue::from_zvalue(&zval),
            Err(DbusError::TooDeep)
        ));

        let mut dval = DbusValue::Byte(7);
        for _ in 0..=MAX_VARIANT_DEPTH {
            dval = DbusValue::Variant(Box::new(dval));
        }
        assert!(matches!(dval.to_zvalue_untyped(), Err(DbusError::TooDeep)));
    }
}
