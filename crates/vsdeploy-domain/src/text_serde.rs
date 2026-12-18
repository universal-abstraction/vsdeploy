//! Serde for values with a validated text form. The text travels inside a named
//! newtype: transparent for postcard, JSON and TOML, and named so that schema
//! tools can tell the types apart and supply valid samples.
use serde::{
    Deserializer, Serializer,
    de::{Error, Visitor},
};
use std::{fmt, marker::PhantomData, str::FromStr};

pub(crate) fn serialize<S: Serializer>(
    name: &'static str,
    value: &impl fmt::Display,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_newtype_struct(name, &value.to_string())
}

pub(crate) fn deserialize<'de, D, T>(name: &'static str, deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr,
    T::Err: fmt::Display,
{
    deserializer.deserialize_newtype_struct(name, Text(PhantomData))
}

struct Text<T>(PhantomData<T>);
impl<'de, T> Visitor<'de> for Text<T>
where
    T: FromStr,
    T::Err: fmt::Display,
{
    type Value = T;
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a validated text value")
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        let text: String = serde::Deserialize::deserialize(deserializer)?;
        text.parse().map_err(D::Error::custom)
    }
    /// Formats that do not mark newtypes hand over the text directly.
    fn visit_str<E: Error>(self, text: &str) -> Result<T, E> {
        text.parse().map_err(E::custom)
    }
}
