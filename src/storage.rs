//! Decodes validated domain values from SQLite rows.

use std::io::{self, ErrorKind::InvalidData};

use rusqlite::{
  Error::{self, FromSqlConversionFailure},
  Row,
  types::Type,
};
use uuid::{Uuid, Variant};

use crate::geometry::Geometry;

/// Parses a hyphenated UUID and accepts only version 7 with the RFC 4122 variant.
fn parse_uuid_v7(value: &str) -> Option<Uuid> {
  if value.len() != 36 {
    return None;
  }
  Uuid::parse_str(value).ok().filter(|id| {
    id.get_version_num() == 7 && id.get_variant() == Variant::RFC4122
  })
}

/// Reads a text column as a validated `UUIDv7` and reports malformed values as conversion errors.
pub(crate) fn read_uuid_v7(
  row: &Row<'_>,
  index: usize,
) -> rusqlite::Result<Uuid> {
  let value: String = row.get(index)?;
  parse_uuid_v7(&value)
    .ok_or_else(|| invalid_column(index, Type::Text, "invalid UUIDv7"))
}

/// Constructs a SQLite conversion error for a column whose stored value fails domain validation.
pub(crate) fn invalid_column(
  index: usize,
  kind: Type,
  message: &'static str,
) -> Error {
  FromSqlConversionFailure(
    index,
    kind,
    Box::new(io::Error::new(InvalidData, message)),
  )
}

/// Encodes geometry for a SQLite text column.
pub(crate) fn encode_geometry(geometry: &Geometry) -> rusqlite::Result<String> {
  serde_json::to_string(geometry)
    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

/// Reads validated geometry from a SQLite text column.
pub(crate) fn decode_geometry(
  row: &Row<'_>,
  index: usize,
) -> rusqlite::Result<Geometry> {
  serde_json::from_str(&row.get::<_, String>(index)?).map_err(|error| {
    rusqlite::Error::FromSqlConversionFailure(
      index,
      Type::Text,
      Box::new(error),
    )
  })
}

/// Reads an optional RFC 3339 timestamp.
pub(crate) fn read_timestamp(
  row: &Row<'_>,
  index: usize,
) -> rusqlite::Result<Option<chrono::DateTime<chrono::Utc>>> {
  row
    .get::<_, Option<String>>(index)?
    .map(|value| {
      value.parse().map_err(|error| {
        Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
      })
    })
    .transpose()
}

/// Encodes an instant as UTC text with fractional seconds when needed.
pub(crate) fn timestamp_text(value: chrono::DateTime<chrono::Utc>) -> String {
  value.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

/// Reads an optional identifier from a SQLite text column.
pub(crate) fn read_optional_uuid(
  row: &Row<'_>,
  index: usize,
) -> rusqlite::Result<Option<Uuid>> {
  row
    .get::<_, Option<String>>(index)?
    .map(|raw| {
      parse_uuid_v7(&raw)
        .ok_or_else(|| invalid_column(index, Type::Text, "invalid UUIDv7"))
    })
    .transpose()
}

/// Reads an exact decimal from a SQLite text column.
pub(crate) fn read_decimal(
  row: &Row<'_>,
  index: usize,
) -> rusqlite::Result<bigdecimal::BigDecimal> {
  row.get::<_, String>(index)?.parse().map_err(|error| {
    FromSqlConversionFailure(index, Type::Text, Box::new(error))
  })
}
