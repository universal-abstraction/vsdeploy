//! Column encodings (docs/contracts/store.md, S2): identifiers and values as
//! their text form, times as Unix milliseconds, commands and states as JSON.
//! Every decoding failure names the record it came from.
use super::StoreError;
use serde::{
    Serialize, de::DeserializeOwned, de::IntoDeserializer, de::value::Error as PlainError,
};
use std::{fmt::Display, str::FromStr};
use vsdeploy_domain::Timestamp;

pub(super) fn invalid(record: &'static str, reason: impl Display) -> StoreError {
    StoreError::Record {
        record,
        reason: reason.to_string(),
    }
}

/// Parse a column holding a value's text form.
pub(super) fn parse<T>(record: &'static str, text: &str) -> Result<T, StoreError>
where
    T: FromStr,
    T::Err: Display,
{
    text.parse().map_err(|error| invalid(record, error))
}

pub(super) fn parse_optional<T>(
    record: &'static str,
    text: Option<&str>,
) -> Result<Option<T>, StoreError>
where
    T: FromStr,
    T::Err: Display,
{
    text.map(|text| parse(record, text)).transpose()
}

pub(super) fn to_json(record: &'static str, value: &impl Serialize) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|error| invalid(record, error))
}

pub(super) fn from_json<T: DeserializeOwned>(
    record: &'static str,
    text: &str,
) -> Result<T, StoreError> {
    serde_json::from_str(text).map_err(|error| invalid(record, error))
}

/// The variant name of a unit-only enum such as `OperationKind`: the text the
/// indexes compare with (`kind <> 'Cancel'`).
pub(super) fn variant(record: &'static str, value: &impl Serialize) -> Result<String, StoreError> {
    let json = to_json(record, value)?;
    json.strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .filter(|name| name.bytes().all(|c| c.is_ascii_alphanumeric()))
        .map(str::to_owned)
        .ok_or_else(|| invalid(record, "not a unit variant"))
}

pub(super) fn from_variant<T: DeserializeOwned>(
    record: &'static str,
    text: &str,
) -> Result<T, StoreError> {
    let deserializer: serde::de::value::StrDeserializer<'_, PlainError> = text.into_deserializer();
    T::deserialize(deserializer).map_err(|error| invalid(record, error))
}

pub(super) fn time(record: &'static str, value: Timestamp) -> Result<i64, StoreError> {
    i64::try_from(value.unix_millis()).map_err(|error| invalid(record, error))
}

pub(super) fn from_time(record: &'static str, value: i64) -> Result<Timestamp, StoreError> {
    u64::try_from(value)
        .map(Timestamp::from_unix_millis)
        .map_err(|error| invalid(record, error))
}

pub(super) fn from_optional_time(
    record: &'static str,
    value: Option<i64>,
) -> Result<Option<Timestamp>, StoreError> {
    value.map(|value| from_time(record, value)).transpose()
}

pub(super) fn count(record: &'static str, value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|error| invalid(record, error))
}

pub(super) fn from_count(record: &'static str, value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|error| invalid(record, error))
}
