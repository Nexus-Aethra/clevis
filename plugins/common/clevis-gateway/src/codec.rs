use clevis_manifest::TypeExpr;
use clevis_rpc::InterfaceTypeDef;
use serde_json::{Map, Number, Value};

pub const MAX_COLLECTION_LEN: usize = 100_000;
pub const MAX_SCHEMA_DEPTH: usize = 32;

const BYTES_SCHEMA_DESCRIPTION: &str = "Raw bytes: JSON string -> UTF-8 bytes, integer array 0..255 -> raw bytes, other JSON -> compact UTF-8 JSON bytes (defaults to {})";

fn write_len(out: &mut Vec<u8>, len: usize) {
    out.extend_from_slice(&(len as u64).to_le_bytes());
}

fn json_integer(value: &Value, path: &str) -> Result<i128, String> {
    let Some(number) = value.as_number() else {
        return Err(format!("{path}: expected integer"));
    };
    if let Some(value) = number.as_i64() {
        return Ok(value as i128);
    }
    if let Some(value) = number.as_u64() {
        return Ok(value as i128);
    }
    Err(format!("{path}: expected integer"))
}

fn encode_integer(
    value: &Value,
    path: &str,
    min: i128,
    max: i128,
    width: usize,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    let number = json_integer(value, path)?;
    if number < min || number > max {
        return Err(format!("{path}: integer out of range"));
    }
    let le = (number as u128).to_le_bytes();
    out.extend_from_slice(&le[..width]);
    Ok(())
}

fn bytes_for_json(value: &Value) -> Result<Vec<u8>, String> {
    match value {
        Value::String(text) => Ok(text.as_bytes().to_vec()),
        Value::Array(items) => {
            let mut bytes = Vec::with_capacity(items.len());
            let mut all_bytes = true;
            for item in items {
                match item.as_u64() {
                    Some(byte) if byte <= 255 => bytes.push(byte as u8),
                    _ => {
                        all_bytes = false;
                        break;
                    }
                }
            }
            if all_bytes {
                Ok(bytes)
            } else {
                serde_json::to_vec(value).map_err(|_| "payload: invalid JSON value".to_string())
            }
        }
        _ => serde_json::to_vec(value).map_err(|_| "payload: invalid JSON value".to_string()),
    }
}

pub fn encode_json(
    payload: &Value,
    ty: &TypeExpr,
    defs: &[InterfaceTypeDef],
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    encode_value(payload, ty, defs, "payload", &mut out)?;
    Ok(out)
}

fn encode_value(
    value: &Value,
    ty: &TypeExpr,
    defs: &[InterfaceTypeDef],
    path: &str,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    match ty {
        TypeExpr::Bytes => {
            let bytes = bytes_for_json(value)?;
            write_len(out, bytes.len());
            out.extend_from_slice(&bytes);
        }
        TypeExpr::String => {
            let Some(text) = value.as_str() else {
                return Err(format!("{path}: expected string"));
            };
            let raw = text.as_bytes();
            write_len(out, raw.len());
            out.extend_from_slice(raw);
        }
        TypeExpr::Bool => {
            let Some(flag) = value.as_bool() else {
                return Err(format!("{path}: expected boolean"));
            };
            out.push(u8::from(flag));
        }
        TypeExpr::I8 => encode_integer(value, path, i8::MIN as i128, i8::MAX as i128, 1, out)?,
        TypeExpr::I16 => encode_integer(value, path, i16::MIN as i128, i16::MAX as i128, 2, out)?,
        TypeExpr::I32 => encode_integer(value, path, i32::MIN as i128, i32::MAX as i128, 4, out)?,
        TypeExpr::I64 => encode_integer(value, path, i64::MIN as i128, i64::MAX as i128, 8, out)?,
        TypeExpr::U8 => encode_integer(value, path, 0, u8::MAX as i128, 1, out)?,
        TypeExpr::U16 => encode_integer(value, path, 0, u16::MAX as i128, 2, out)?,
        TypeExpr::U32 => encode_integer(value, path, 0, u32::MAX as i128, 4, out)?,
        TypeExpr::U64 => encode_integer(value, path, 0, u64::MAX as i128, 8, out)?,
        TypeExpr::F32 => {
            let Some(number) = value.as_number().and_then(Number::as_f64) else {
                return Err(format!("{path}: expected number"));
            };
            let narrowed = number as f32;
            if !narrowed.is_finite() {
                return Err(format!("{path}: number out of range"));
            }
            out.extend_from_slice(&narrowed.to_le_bytes());
        }
        TypeExpr::F64 => {
            let Some(number) = value.as_number().and_then(Number::as_f64) else {
                return Err(format!("{path}: expected number"));
            };
            if !number.is_finite() {
                return Err(format!("{path}: expected finite number"));
            }
            out.extend_from_slice(&number.to_le_bytes());
        }
        TypeExpr::List(inner) => {
            let Some(items) = value.as_array() else {
                return Err(format!("{path}: expected array"));
            };
            write_len(out, items.len());
            for (index, item) in items.iter().enumerate() {
                let item_path = format!("{path}[{index}]");
                encode_value(item, inner, defs, &item_path, out)?;
            }
        }
        TypeExpr::Option(inner) => {
            if value.is_null() {
                out.push(0);
            } else {
                out.push(1);
                encode_value(value, inner, defs, path, out)?;
            }
        }
        TypeExpr::Named(name) => {
            let Some(def) = defs.iter().find(|def| def.name == *name) else {
                return Err(format!("{path}: unknown type {name}"));
            };
            let Some(map) = value.as_object() else {
                return Err(format!("{path}: expected object"));
            };
            for key in map.keys() {
                if !def.fields.iter().any(|field| field.name == *key) {
                    return Err(format!("{path}.{key}: unknown field"));
                }
            }
            for field in &def.fields {
                let field_path = format!("{path}.{}", field.name);
                let field_ty = TypeExpr::parse(&field.ty)
                    .map_err(|_| format!("{field_path}: invalid type"))?;
                match map.get(&field.name) {
                    Some(field_value) => {
                        encode_value(field_value, &field_ty, defs, &field_path, out)?
                    }
                    None => {
                        if matches!(field_ty, TypeExpr::Option(_)) {
                            out.push(0);
                        } else {
                            return Err(format!("{field_path}: missing required field"));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize, path: &str) -> Result<&'a [u8], String> {
        if len > self.remaining() {
            return Err(format!("{path}: unexpected end of input"));
        }
        let slice = &self.bytes[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    fn read_u8(&mut self, path: &str) -> Result<u8, String> {
        Ok(self.read_bytes(1, path)?[0])
    }

    fn read_u64(&mut self, path: &str) -> Result<u64, String> {
        let slice = self.read_bytes(8, path)?;
        let mut buf = [0u8; 8];
        buf.copy_from_slice(slice);
        Ok(u64::from_le_bytes(buf))
    }

    fn read_prefixed_bytes(&mut self, path: &str) -> Result<&'a [u8], String> {
        let len = self.read_u64(path)?;
        let len = usize::try_from(len).map_err(|_| format!("{path}: unexpected end of input"))?;
        self.read_bytes(len, path)
    }

    fn read_len(&mut self, path: &str) -> Result<usize, String> {
        let raw = self.read_u64(path)?;
        if raw > MAX_COLLECTION_LEN as u64 {
            return Err(format!("{path}: collection length exceeds limit"));
        }
        Ok(raw as usize)
    }
}

fn read_unsigned(reader: &mut Reader<'_>, path: &str, width: usize) -> Result<u64, String> {
    let slice = reader.read_bytes(width, path)?;
    let mut buf = [0u8; 8];
    buf[..width].copy_from_slice(slice);
    Ok(u64::from_le_bytes(buf))
}

fn read_signed(reader: &mut Reader<'_>, path: &str, width: usize) -> Result<i64, String> {
    let slice = reader.read_bytes(width, path)?;
    let fill = if slice[width - 1] & 0x80 != 0 {
        0xff
    } else {
        0x00
    };
    let mut buf = [fill; 8];
    buf[..width].copy_from_slice(slice);
    Ok(i64::from_le_bytes(buf))
}

pub fn decode_binary(
    bytes: &[u8],
    ty: &TypeExpr,
    defs: &[InterfaceTypeDef],
) -> Result<Value, String> {
    let mut reader = Reader { bytes, pos: 0 };
    let value = decode_value(&mut reader, ty, defs, "output")?;
    if reader.remaining() != 0 {
        return Err("output: unexpected trailing bytes".to_string());
    }
    Ok(value)
}

fn decode_value(
    reader: &mut Reader<'_>,
    ty: &TypeExpr,
    defs: &[InterfaceTypeDef],
    path: &str,
) -> Result<Value, String> {
    match ty {
        TypeExpr::Bytes => {
            let raw = reader.read_prefixed_bytes(path)?;
            if let Ok(value) = serde_json::from_slice::<Value>(raw) {
                return Ok(value);
            }
            if let Ok(text) = std::str::from_utf8(raw) {
                return Ok(Value::String(text.to_string()));
            }
            let hex: String = raw.iter().map(|byte| format!("{byte:02x}")).collect();
            let mut map = Map::new();
            map.insert("bytes_hex".to_string(), Value::String(hex));
            Ok(Value::Object(map))
        }
        TypeExpr::String => {
            let raw = reader.read_prefixed_bytes(path)?;
            let text =
                std::str::from_utf8(raw).map_err(|_| format!("{path}: invalid UTF-8 string"))?;
            Ok(Value::String(text.to_string()))
        }
        TypeExpr::Bool => match reader.read_u8(path)? {
            0 => Ok(Value::Bool(false)),
            1 => Ok(Value::Bool(true)),
            _ => Err(format!("{path}: invalid boolean value")),
        },
        TypeExpr::I8 => Ok(Value::Number(Number::from(read_signed(reader, path, 1)?))),
        TypeExpr::I16 => Ok(Value::Number(Number::from(read_signed(reader, path, 2)?))),
        TypeExpr::I32 => Ok(Value::Number(Number::from(read_signed(reader, path, 4)?))),
        TypeExpr::I64 => Ok(Value::Number(Number::from(read_signed(reader, path, 8)?))),
        TypeExpr::U8 => Ok(Value::Number(Number::from(read_unsigned(reader, path, 1)?))),
        TypeExpr::U16 => Ok(Value::Number(Number::from(read_unsigned(reader, path, 2)?))),
        TypeExpr::U32 => Ok(Value::Number(Number::from(read_unsigned(reader, path, 4)?))),
        TypeExpr::U64 => Ok(Value::Number(Number::from(read_unsigned(reader, path, 8)?))),
        TypeExpr::F32 => {
            let slice = reader.read_bytes(4, path)?;
            let mut buf = [0u8; 4];
            buf.copy_from_slice(slice);
            let value = f32::from_le_bytes(buf);
            if !value.is_finite() {
                return Err(format!("{path}: non-finite float"));
            }
            let number = Number::from_f64(f64::from(value))
                .ok_or_else(|| format!("{path}: invalid float"))?;
            Ok(Value::Number(number))
        }
        TypeExpr::F64 => {
            let slice = reader.read_bytes(8, path)?;
            let mut buf = [0u8; 8];
            buf.copy_from_slice(slice);
            let value = f64::from_le_bytes(buf);
            if !value.is_finite() {
                return Err(format!("{path}: non-finite float"));
            }
            let number = Number::from_f64(value).ok_or_else(|| format!("{path}: invalid float"))?;
            Ok(Value::Number(number))
        }
        TypeExpr::List(inner) => {
            let len = reader.read_len(path)?;
            let mut items = Vec::with_capacity(len);
            for index in 0..len {
                let item_path = format!("{path}[{index}]");
                items.push(decode_value(reader, inner, defs, &item_path)?);
            }
            Ok(Value::Array(items))
        }
        TypeExpr::Option(inner) => match reader.read_u8(path)? {
            0 => Ok(Value::Null),
            1 => decode_value(reader, inner, defs, path),
            _ => Err(format!("{path}: invalid option tag")),
        },
        TypeExpr::Named(name) => {
            let Some(def) = defs.iter().find(|def| def.name == *name) else {
                return Err(format!("{path}: unknown type {name}"));
            };
            let mut map = Map::new();
            for field in &def.fields {
                let field_path = format!("{path}.{}", field.name);
                let field_ty = TypeExpr::parse(&field.ty)
                    .map_err(|_| format!("{field_path}: invalid type"))?;
                let value = decode_value(reader, &field_ty, defs, &field_path)?;
                map.insert(field.name.clone(), value);
            }
            Ok(Value::Object(map))
        }
    }
}

pub fn schema_for_type(defs: &[InterfaceTypeDef], type_name: &str) -> Value {
    let Ok(ty) = TypeExpr::parse(type_name) else {
        return Value::Object(Map::new());
    };
    schema_for_expr(&ty, defs, 0)
}

fn schema_for_expr(ty: &TypeExpr, defs: &[InterfaceTypeDef], depth: usize) -> Value {
    if depth >= MAX_SCHEMA_DEPTH {
        return Value::Object(Map::new());
    }
    match ty {
        TypeExpr::Bytes => {
            let mut map = Map::new();
            map.insert(
                "description".to_string(),
                Value::String(BYTES_SCHEMA_DESCRIPTION.to_string()),
            );
            Value::Object(map)
        }
        TypeExpr::String => type_schema("string"),
        TypeExpr::Bool => type_schema("boolean"),
        TypeExpr::I8
        | TypeExpr::I16
        | TypeExpr::I32
        | TypeExpr::I64
        | TypeExpr::U8
        | TypeExpr::U16
        | TypeExpr::U32
        | TypeExpr::U64 => type_schema("integer"),
        TypeExpr::F32 | TypeExpr::F64 => type_schema("number"),
        TypeExpr::List(inner) => {
            let mut map = Map::new();
            map.insert("type".to_string(), Value::String("array".to_string()));
            map.insert("items".to_string(), schema_for_expr(inner, defs, depth + 1));
            Value::Object(map)
        }
        TypeExpr::Option(inner) => {
            let mut map = Map::new();
            map.insert(
                "anyOf".to_string(),
                Value::Array(vec![
                    schema_for_expr(inner, defs, depth + 1),
                    type_schema("null"),
                ]),
            );
            Value::Object(map)
        }
        TypeExpr::Named(name) => {
            let Some(def) = defs.iter().find(|def| def.name == *name) else {
                return Value::Object(Map::new());
            };
            let mut properties = Map::new();
            let mut required = Vec::new();
            for field in &def.fields {
                let parsed = TypeExpr::parse(&field.ty);
                let field_schema = match &parsed {
                    Ok(field_ty) => schema_for_expr(field_ty, defs, depth + 1),
                    Err(_) => Value::Object(Map::new()),
                };
                properties.insert(field.name.clone(), field_schema);
                if !matches!(parsed, Ok(TypeExpr::Option(_))) {
                    required.push(Value::String(field.name.clone()));
                }
            }
            let mut map = Map::new();
            map.insert("type".to_string(), Value::String("object".to_string()));
            map.insert("properties".to_string(), Value::Object(properties));
            map.insert("required".to_string(), Value::Array(required));
            map.insert("additionalProperties".to_string(), Value::Bool(false));
            Value::Object(map)
        }
    }
}

fn type_schema(kind: &str) -> Value {
    let mut map = Map::new();
    map.insert("type".to_string(), Value::String(kind.to_string()));
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_rpc::{InterfaceTypeDef, InterfaceTypeField};
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    fn parse(ty: &str) -> TypeExpr {
        TypeExpr::parse(ty).unwrap()
    }

    fn echo_defs() -> Vec<InterfaceTypeDef> {
        vec![InterfaceTypeDef {
            name: "Echo".to_string(),
            fields: vec![
                InterfaceTypeField {
                    name: "name".to_string(),
                    ty: "string".to_string(),
                },
                InterfaceTypeField {
                    name: "count".to_string(),
                    ty: "u32".to_string(),
                },
                InterfaceTypeField {
                    name: "tags".to_string(),
                    ty: "list<string>".to_string(),
                },
                InterfaceTypeField {
                    name: "note".to_string(),
                    ty: "option<string>".to_string(),
                },
            ],
        }]
    }

    #[test]
    fn primitive_roundtrip() {
        let cases = [
            (json!("hello"), "string"),
            (json!(""), "string"),
            (json!(true), "bool"),
            (json!(false), "bool"),
            (json!(-128), "i8"),
            (json!(127), "i8"),
            (json!(-32768), "i16"),
            (json!(65535), "u16"),
            (json!(-2147483648i64), "i32"),
            (json!(4294967295u64), "u32"),
            (json!(-9007199254740993i64), "i64"),
            (json!(9007199254740993u64), "u64"),
            (json!(1.5), "f32"),
            (json!(-2.25), "f64"),
        ];
        for (value, ty_name) in cases {
            let ty = parse(ty_name);
            let encoded = encode_json(&value, &ty, &[]).unwrap();
            let decoded = decode_binary(&encoded, &ty, &[]).unwrap();
            assert_eq!(decoded, value, "roundtrip failed for {ty_name}");
        }
    }

    #[test]
    fn option_and_list_roundtrip() {
        let opt = parse("option<string>");
        let none_bytes = encode_json(&Value::Null, &opt, &[]).unwrap();
        assert_eq!(none_bytes, vec![0]);
        assert_eq!(decode_binary(&none_bytes, &opt, &[]).unwrap(), Value::Null);

        let some_bytes = encode_json(&json!("hi"), &opt, &[]).unwrap();
        assert_eq!(some_bytes[0], 1);
        assert_eq!(decode_binary(&some_bytes, &opt, &[]).unwrap(), json!("hi"));

        let list = parse("list<u16>");
        let encoded = encode_json(&json!([1, 2, 65535]), &list, &[]).unwrap();
        assert_eq!(&encoded[..8], &3u64.to_le_bytes());
        assert_eq!(
            decode_binary(&encoded, &list, &[]).unwrap(),
            json!([1, 2, 65535])
        );
    }

    #[test]
    fn struct_roundtrip_and_bincode_wire_compat() {
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        struct WireEcho {
            name: String,
            count: u32,
            tags: Vec<String>,
            note: Option<String>,
        }

        let defs = echo_defs();
        let ty = parse("Echo");

        let value = json!({
            "name": "alpha",
            "count": 7,
            "tags": ["x", "y"],
            "note": "hello"
        });
        let encoded = encode_json(&value, &ty, &defs).unwrap();
        let wire = WireEcho {
            name: "alpha".to_string(),
            count: 7,
            tags: vec!["x".to_string(), "y".to_string()],
            note: Some("hello".to_string()),
        };
        let bincode_bytes = clevis_rpc::encode_typed(&wire).unwrap();
        assert_eq!(encoded, bincode_bytes);
        assert_eq!(decode_binary(&bincode_bytes, &ty, &defs).unwrap(), value);

        let none_value = json!({
            "name": "alpha",
            "count": 7,
            "tags": [],
            "note": null
        });
        let none_encoded = encode_json(&none_value, &ty, &defs).unwrap();
        let wire_none = WireEcho {
            name: "alpha".to_string(),
            count: 7,
            tags: vec![],
            note: None,
        };
        assert_eq!(none_encoded, clevis_rpc::encode_typed(&wire_none).unwrap());
        assert_eq!(
            decode_binary(&none_encoded, &ty, &defs).unwrap(),
            none_value
        );
    }

    #[test]
    fn option_field_omission_encodes_none() {
        let defs = echo_defs();
        let ty = parse("Echo");
        let with_null = json!({
            "name": "a",
            "count": 1,
            "tags": [],
            "note": null
        });
        let omitted = json!({
            "name": "a",
            "count": 1,
            "tags": []
        });
        let null_bytes = encode_json(&with_null, &ty, &defs).unwrap();
        let omitted_bytes = encode_json(&omitted, &ty, &defs).unwrap();
        assert_eq!(null_bytes, omitted_bytes);
        let decoded = decode_binary(&omitted_bytes, &ty, &defs).unwrap();
        assert_eq!(
            decoded,
            json!({
                "name": "a",
                "count": 1,
                "tags": [],
                "note": null
            })
        );
    }

    #[test]
    fn bytes_input_forms_and_output_fallbacks() {
        let ty = parse("bytes");

        let encoded_string = encode_json(&json!("hi"), &ty, &[]).unwrap();
        assert_eq!(&encoded_string[..8], &2u64.to_le_bytes());
        assert_eq!(&encoded_string[8..], b"hi");
        assert_eq!(
            decode_binary(&encoded_string, &ty, &[]).unwrap(),
            json!("hi")
        );

        let encoded_array = encode_json(&json!([65, 66]), &ty, &[]).unwrap();
        assert_eq!(&encoded_array[..8], &2u64.to_le_bytes());
        assert_eq!(&encoded_array[8..], b"AB");
        assert_eq!(
            decode_binary(&encoded_array, &ty, &[]).unwrap(),
            json!("AB")
        );

        let default_payload = encode_json(&json!({}), &ty, &[]).unwrap();
        assert_eq!(&default_payload[..8], &2u64.to_le_bytes());
        assert_eq!(&default_payload[8..], b"{}");
        assert_eq!(
            decode_binary(&default_payload, &ty, &[]).unwrap(),
            json!({})
        );

        for value in [json!(5), json!(true), json!(null), json!("5")] {
            let encoded = encode_json(&value, &ty, &[]).unwrap();
            let decoded = decode_binary(&encoded, &ty, &[]).unwrap();
            if value == json!("5") {
                // Raw UTF-8 "5" is valid JSON, so decoding yields number 5.
                assert_eq!(decoded, json!(5));
            } else {
                assert_eq!(decoded, value);
            }
        }

        let encoded_json_bytes = encode_json(&json!([256]), &ty, &[]).unwrap();
        assert_eq!(&encoded_json_bytes[8..], b"[256]");
        assert_eq!(
            decode_binary(&encoded_json_bytes, &ty, &[]).unwrap(),
            json!([256])
        );

        // Decode output: JSON bytes win over UTF-8 string interpretation.
        let mut output_json = 7u64.to_le_bytes().to_vec();
        output_json.extend_from_slice(br#"{"a":1}"#);
        assert_eq!(
            decode_binary(&output_json, &ty, &[]).unwrap(),
            json!({"a": 1})
        );

        // Decode output: non-JSON UTF-8 becomes a JSON string.
        let mut output_text = 5u64.to_le_bytes().to_vec();
        output_text.extend_from_slice(b"plain");
        assert_eq!(
            decode_binary(&output_text, &ty, &[]).unwrap(),
            json!("plain")
        );

        // Decode output: non-UTF-8 bytes become lowercase hex.
        let mut output_binary = 2u64.to_le_bytes().to_vec();
        output_binary.extend_from_slice(&[0xff, 0x00]);
        assert_eq!(
            decode_binary(&output_binary, &ty, &[]).unwrap(),
            json!({"bytes_hex": "ff00"})
        );
    }

    #[test]
    fn errors_include_paths_but_not_values() {
        let defs = echo_defs();
        let ty = parse("Echo");

        let missing = json!({
            "name": "top-secret-value",
            "tags": []
        });
        let err = encode_json(&missing, &ty, &defs).unwrap_err();
        assert_eq!(err, "payload.count: missing required field");
        assert!(!err.contains("top-secret-value"));

        let unknown = json!({
            "name": "x",
            "count": 1,
            "tags": [],
            "extra": "hidden-secret"
        });
        let err = encode_json(&unknown, &ty, &defs).unwrap_err();
        assert_eq!(err, "payload.extra: unknown field");
        assert!(!err.contains("hidden-secret"));

        let wrong_type = json!({
            "name": "secret-name",
            "count": "not-a-number",
            "tags": []
        });
        let err = encode_json(&wrong_type, &ty, &defs).unwrap_err();
        assert_eq!(err, "payload.count: expected integer");
        assert!(!err.contains("not-a-number"));
        assert!(!err.contains("secret-name"));

        let out_of_range = json!({
            "name": "x",
            "count": 4294967296u64,
            "tags": []
        });
        let err = encode_json(&out_of_range, &ty, &defs).unwrap_err();
        assert_eq!(err, "payload.count: integer out of range");
        assert!(!err.contains("4294967296"));

        let list_item = json!({
            "name": "x",
            "count": 1,
            "tags": ["ok", 5]
        });
        let err = encode_json(&list_item, &ty, &defs).unwrap_err();
        assert_eq!(err, "payload.tags[1]: expected string");
        assert!(!err.contains("[1, 5]"));

        let not_object = json!("secret-string");
        let err = encode_json(&not_object, &ty, &defs).unwrap_err();
        assert_eq!(err, "payload: expected object");
        assert!(!err.contains("secret-string"));
    }

    #[test]
    fn decode_rejects_trailing_bytes_and_truncation() {
        let ty = parse("u32");
        let mut bytes = encode_json(&json!(7), &ty, &[]).unwrap();
        bytes.push(0);
        let err = decode_binary(&bytes, &ty, &[]).unwrap_err();
        assert!(err.contains("trailing"));

        let truncated = &bytes[..2];
        let err = decode_binary(truncated, &ty, &[]).unwrap_err();
        assert!(err.contains("unexpected end of input"));

        let err = decode_binary(&[], &parse("string"), &[]).unwrap_err();
        assert!(err.contains("unexpected end of input"));
    }

    #[test]
    fn decode_rejects_invalid_primitive_payloads() {
        let bool_ty = parse("bool");
        assert!(decode_binary(&[2], &bool_ty, &[]).is_err());

        let string_ty = parse("string");
        let mut bad_utf8 = 1u64.to_le_bytes().to_vec();
        bad_utf8.push(0xff);
        assert!(decode_binary(&bad_utf8, &string_ty, &[]).is_err());

        let f64_ty = parse("f64");
        let nan = f64::NAN.to_le_bytes();
        assert!(decode_binary(&nan, &f64_ty, &[]).is_err());
        let inf = f32::INFINITY.to_le_bytes();
        assert!(decode_binary(&inf, &parse("f32"), &[]).is_err());

        let option_ty = parse("option<u8>");
        assert!(decode_binary(&[2, 0], &option_ty, &[]).is_err());
    }

    #[test]
    fn decode_guards_collection_lengths() {
        let list_ty = parse("list<u32>");
        let too_long = (MAX_COLLECTION_LEN as u64 + 1).to_le_bytes();
        let err = decode_binary(&too_long, &list_ty, &[]).unwrap_err();
        assert!(err.contains("collection length exceeds limit"));

        // Empty-field struct items consume zero bytes; the guard must still
        // reject an absurd length instead of looping.
        let defs = vec![InterfaceTypeDef {
            name: "Empty".to_string(),
            fields: vec![],
        }];
        let list_empty = parse("list<Empty>");
        let huge = 1_000_000_000u64.to_le_bytes();
        let err = decode_binary(&huge, &list_empty, &defs).unwrap_err();
        assert!(err.contains("collection length exceeds limit"));

        let truncated_string = 1u64.to_le_bytes().to_vec();
        let err = decode_binary(&truncated_string, &parse("string"), &[]).unwrap_err();
        assert!(err.contains("unexpected end of input"));
    }

    #[test]
    fn schema_generation_expands_structs_and_excludes_option_required() {
        let defs = vec![
            InterfaceTypeDef {
                name: "Inner".to_string(),
                fields: vec![
                    InterfaceTypeField {
                        name: "flag".to_string(),
                        ty: "bool".to_string(),
                    },
                    InterfaceTypeField {
                        name: "ratio".to_string(),
                        ty: "f64".to_string(),
                    },
                ],
            },
            InterfaceTypeDef {
                name: "Node".to_string(),
                fields: vec![
                    InterfaceTypeField {
                        name: "name".to_string(),
                        ty: "string".to_string(),
                    },
                    InterfaceTypeField {
                        name: "count".to_string(),
                        ty: "u32".to_string(),
                    },
                    InterfaceTypeField {
                        name: "tags".to_string(),
                        ty: "list<string>".to_string(),
                    },
                    InterfaceTypeField {
                        name: "note".to_string(),
                        ty: "option<string>".to_string(),
                    },
                    InterfaceTypeField {
                        name: "inner".to_string(),
                        ty: "Inner".to_string(),
                    },
                ],
            },
        ];

        let schema = schema_for_type(&defs, "Node");
        assert_eq!(
            schema,
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "count": {"type": "integer"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "note": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                    "inner": {
                        "type": "object",
                        "properties": {
                            "flag": {"type": "boolean"},
                            "ratio": {"type": "number"}
                        },
                        "required": ["flag", "ratio"],
                        "additionalProperties": false
                    }
                },
                "required": ["name", "count", "tags", "inner"],
                "additionalProperties": false
            })
        );

        let bytes_schema = schema_for_type(&defs, "bytes");
        assert!(bytes_schema.get("description").is_some());
        assert!(bytes_schema.get("type").is_none());

        assert_eq!(
            schema_for_type(&defs, "list<option<u32>>"),
            json!({
                "type": "array",
                "items": {"anyOf": [{"type": "integer"}, {"type": "null"}]}
            })
        );
        assert_eq!(schema_for_type(&defs, "not a type"), json!({}));
        assert_eq!(schema_for_type(&defs, "Missing"), json!({}));
    }

    #[test]
    fn schema_depth_is_bounded() {
        let mut deep = String::from("u32");
        for _ in 0..(MAX_SCHEMA_DEPTH + 8) {
            deep = format!("list<{deep}>");
        }
        let schema = schema_for_type(&[], &deep);
        let mut cursor = &schema;
        let mut array_depth = 0usize;
        while cursor.get("type") == Some(&json!("array")) {
            array_depth += 1;
            cursor = cursor.get("items").expect("array schema has items");
            assert!(array_depth <= MAX_SCHEMA_DEPTH);
        }
        assert_eq!(array_depth, MAX_SCHEMA_DEPTH);
        assert_eq!(cursor, &json!({}));

        let loop_defs = vec![InterfaceTypeDef {
            name: "Loop".to_string(),
            fields: vec![InterfaceTypeField {
                name: "next".to_string(),
                ty: "option<Loop>".to_string(),
            }],
        }];
        let schema = schema_for_type(&loop_defs, "Loop");
        assert_eq!(schema["type"], json!("object"));
    }
}
