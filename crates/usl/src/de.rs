use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, IntoDeserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use usl_core::value::Value;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct DeError(pub String);

impl de::Error for DeError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        DeError(msg.to_string())
    }
}

/// Wrapper for deserializing a USL `Value` via `serde`.
pub struct ValueDeserializer(pub Value);

pub fn from_value<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, DeError> {
    T::deserialize(ValueDeserializer(value))
}

impl<'de> Deserializer<'de> for ValueDeserializer {
    type Error = DeError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Int(n) => visitor.visit_i64(n),
            Value::Float(f) => visitor.visit_f64(f),
            Value::Str(s) => visitor.visit_string(s),
            Value::Bool(b) => visitor.visit_bool(b),
            Value::Null => visitor.visit_unit(),
            Value::List(xs) => visitor.visit_seq(ListAccess {
                iter: xs.into_iter(),
            }),
            Value::Record(map) | Value::Struct { fields: map, .. } => visitor.visit_map(RecordAccess {
                iter: map.into_iter(),
                pending_value: None,
            }),
            Value::Newtype { inner, .. } => ValueDeserializer(*inner).deserialize_any(visitor),
            Value::EnumVariant {
                variant, payload, ..
            } => match payload {
                None => visitor.visit_string(variant),
                Some(inner) => {
                    let mut map = BTreeMap::new();
                    map.insert(variant, *inner);
                    visitor.visit_map(RecordAccess {
                        iter: map.into_iter(),
                        pending_value: None,
                    })
                }
            },
            Value::Closure { .. } | Value::Builtin { .. } => {
                Err(DeError("cannot deserialize a USL function into Rust data".into()))
            }
            Value::Thunk(_) => Err(DeError("cannot deserialize an unforced thunk".into())),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Null => visitor.visit_none(),
            other => visitor.visit_some(ValueDeserializer(other)),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Newtype { inner, .. } => {
                visitor.visit_newtype_struct(ValueDeserializer(*inner))
            }
            other => visitor.visit_newtype_struct(ValueDeserializer(other)),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.0 {
            Value::Str(s) => visitor.visit_enum(s.into_deserializer()),
            Value::EnumVariant {
                variant, payload, ..
            } => match payload {
                None => visitor.visit_enum(variant.into_deserializer()),
                Some(inner) => visitor.visit_enum(EnumVariantAccess {
                    variant,
                    payload: *inner,
                }),
            },
            Value::Newtype { inner, .. } => {
                ValueDeserializer(*inner).deserialize_enum(_name, _variants, visitor)
            }
            other => Err(DeError(format!(
                "expected enum variant, got {}",
                other.type_name()
            ))),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
        ignored_any
    }
}

struct EnumVariantAccess {
    variant: String,
    payload: Value,
}

impl<'de> de::EnumAccess<'de> for EnumVariantAccess {
    type Error = DeError;
    type Variant = Self;

    fn variant_seed<V: de::DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let v = seed.deserialize(self.variant.clone().into_deserializer())?;
        Ok((v, self))
    }
}

impl<'de> de::VariantAccess<'de> for EnumVariantAccess {
    type Error = DeError;

    fn unit_variant(self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn newtype_variant_seed<T: de::DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        seed.deserialize(ValueDeserializer(self.payload))
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        ValueDeserializer(self.payload).deserialize_seq(visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        ValueDeserializer(self.payload).deserialize_map(visitor)
    }
}

struct ListAccess {
    iter: std::vec::IntoIter<Value>,
}

impl<'de> SeqAccess<'de> for ListAccess {
    type Error = DeError;

    fn next_element_seed<T: de::DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        match self.iter.next() {
            Some(v) => seed.deserialize(ValueDeserializer(v)).map(Some),
            None => Ok(None),
        }
    }
}

struct RecordAccess {
    iter: std::collections::btree_map::IntoIter<String, Value>,
    pending_value: Option<Value>,
}

impl<'de> MapAccess<'de> for RecordAccess {
    type Error = DeError;

    fn next_key_seed<K: de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.iter.next() {
            Some((k, v)) => {
                self.pending_value = Some(v);
                seed.deserialize(k.into_deserializer()).map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V: de::DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let v = self
            .pending_value
            .take()
            .ok_or_else(|| DeError("missing map value".into()))?;
        seed.deserialize(ValueDeserializer(v))
    }
}

/// Helper to deserialize an untyped `usl::Value` inside schema-generated `Any` fields.
pub fn deserialize_any_value<'de, D: Deserializer<'de>>(d: D) -> Result<Value, D::Error> {
    struct AnyVisitor;
    impl<'de> Visitor<'de> for AnyVisitor {
        type Value = Value;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "any USL value")
        }
        fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
            Ok(Value::Bool(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
            Ok(Value::Int(v))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
            Ok(Value::Int(v as i64))
        }
        fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
            Ok(Value::Float(v))
        }
        fn visit_str<E>(self, v: &str) -> Result<Value, E> {
            Ok(Value::Str(v.to_string()))
        }
        fn visit_string<E>(self, v: String) -> Result<Value, E> {
            Ok(Value::Str(v))
        }
        fn visit_unit<E>(self) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_none<E>(self) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Value, D2::Error> {
            deserialize_any_value(d)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
            let mut xs = Vec::new();
            while let Some(v) = seq.next_element_seed(AnySeed)? {
                xs.push(v);
            }
            Ok(Value::List(xs))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
            let mut m = BTreeMap::new();
            while let Some(k) = map.next_key::<String>()? {
                let v = map.next_value_seed(AnySeed)?;
                m.insert(k, v);
            }
            Ok(Value::Record(m))
        }
    }

    struct AnySeed;
    impl<'de> de::DeserializeSeed<'de> for AnySeed {
        type Value = Value;
        fn deserialize<D2: Deserializer<'de>>(self, d: D2) -> Result<Value, D2::Error> {
            deserialize_any_value(d)
        }
    }

    d.deserialize_any(AnyVisitor)
}
