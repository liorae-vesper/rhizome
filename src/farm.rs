//! Validated farm records and their SQLite operations.

use rusqlite::{
  Connection, OptionalExtension, Row, TransactionBehavior, params, types::Type,
};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, Permission},
  names::bounded_name,
  storage::{invalid_column, read_uuid_v7},
};

/// The validated geographic position used by farm records.
pub use crate::geometry::Position;

/// Units supported by the published area model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitOfArea {
  /// Square meters.
  SquareMeters,
  /// Hectares.
  Hectares,
  /// Acres.
  Acres,
}

impl UnitOfArea {
  /// Returns the area unit label stored in SQLite.
  pub(crate) fn as_str(self) -> &'static str {
    match self {
      Self::SquareMeters => "square_meters",
      Self::Hectares => "hectares",
      Self::Acres => "acres",
    }
  }

  /// Decodes an area unit from its stored SQLite label.
  pub(crate) fn parse(value: &str) -> Option<Self> {
    match value {
      "square_meters" => Some(Self::SquareMeters),
      "hectares" => Some(Self::Hectares),
      "acres" => Some(Self::Acres),
      _ => None,
    }
  }
}

/// A positive, finite area measurement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
  /// The positive, finite magnitude in the recorded unit.
  amount: f64,
  /// The unit used to interpret the magnitude.
  unit: UnitOfArea,
}

impl Area {
  /// Creates a measurement if its amount is finite and strictly positive.
  pub fn new(amount: f64, unit: UnitOfArea) -> Option<Self> {
    (amount.is_finite() && amount > 0.0).then_some(Self { amount, unit })
  }

  /// Returns the measured amount and unit.
  pub fn measurement(self) -> (f64, UnitOfArea) {
    (self.amount, self.unit)
  }
}

/// Validated values shared by farm registration and edits.
#[derive(Clone, Debug, PartialEq)]
pub struct FarmDetails {
  /// The trimmed name containing 1–100 UTF-16 code units.
  name: String,
  /// The farm’s geographic reference position.
  location: Position,
  /// The farm’s total area.
  area: Area,
}

impl FarmDetails {
  /// Creates farm details if the trimmed name contains 1–100 UTF-16 code units.
  pub fn new(name: &str, location: Position, area: Area) -> Option<Self> {
    Some(Self {
      name: bounded_name(name)?,
      location,
      area,
    })
  }

  /// Returns the normalized name.
  pub fn name(&self) -> &str {
    &self.name
  }

  /// Returns the farm's location.
  pub fn location(&self) -> Position {
    self.location
  }

  /// Returns the farm's total area.
  pub fn area(&self) -> Area {
    self.area
  }
}

/// A snapshot of a persisted farm.
#[derive(Clone, Debug, PartialEq)]
pub struct Farm {
  /// The farm's `UUIDv7` identifier.
  pub id: Uuid,
  /// Its editable values at the time of the read.
  pub details: FarmDetails,
}

/// Failures that can arise when editing a farm.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
  /// No farm has the requested identifier.
  #[error("farm not found")]
  NotFound,
  /// The farm changed after the snapshot was read.
  #[error("farm snapshot is stale")]
  Conflict,
  /// The actor lacks permission to edit the farm.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// The database rejected the operation.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

/// A page of farms and the cursor for the next page, when present.
pub type FarmPage = (Vec<Farm>, Option<Uuid>);

impl Database {
  /// Registers a farm using a new `UUIDv7`.
  ///
  /// # Errors
  ///
  /// Returns the SQLite error if the farm could not be inserted.
  pub fn register_farm(&self, details: FarmDetails) -> rusqlite::Result<Farm> {
    let id = Uuid::now_v7();
    self.connection.execute(
            "INSERT INTO farms (id, name, location, total_area, unit_of_area) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id.to_string(), details.name, encode_position(details.location)?, details.area.amount, details.area.unit.as_str()],
        )?;
    Ok(Farm { id, details })
  }

  /// Reads a farm by ID.
  ///
  /// # Errors
  ///
  /// Returns an error when storage fails or the stored record is invalid.
  pub fn get_farm(&self, id: Uuid) -> rusqlite::Result<Option<Farm>> {
    get(&self.connection, id)
  }

  /// Lists farms in ascending ID order and returns a continuation cursor when more records remain.
  ///
  /// # Errors
  ///
  /// Returns an error when the limit is outside 1–200, storage fails, or a row is invalid.
  pub fn list_farms(
    &self,
    limit: u16,
    after: Option<Uuid>,
  ) -> rusqlite::Result<FarmPage> {
    if !(1..=200).contains(&limit) {
      return Err(rusqlite::Error::InvalidParameterName(
        "limit must be between 1 and 200".to_owned(),
      ));
    }
    let mut statement = self.connection.prepare(
            "SELECT id, name, location, total_area, unit_of_area FROM farms WHERE id > ?1 ORDER BY id LIMIT ?2",
        )?;
    let mut farms = statement
      .query_map(
        params![
          after.map_or_else(String::new, |id| id.to_string()),
          limit + 1
        ],
        decode,
      )?
      .collect::<rusqlite::Result<Vec<_>>>()?;
    let next = if farms.len() > usize::from(limit) {
      farms.pop();
      farms.last().map(|farm| farm.id)
    } else {
      None
    };
    Ok((farms, next))
  }

  /// Updates a farm if its current values still match the supplied snapshot.
  ///
  /// # Errors
  ///
  /// Returns an error if the farm is missing, the snapshot is stale, or storage fails.
  pub fn edit_farm(
    &mut self,
    expected: &Farm,
    details: &FarmDetails,
  ) -> Result<(), EditError> {
    self.in_transaction(TransactionBehavior::Immediate, |tx| {
      edit(tx, expected, details)
    })
  }

  /// Reads a farm after checking the actor's membership.
  ///
  /// # Errors
  ///
  /// Returns an error if access or storage fails, or the persisted values are invalid.
  pub fn get_farm_as(
    &mut self,
    actor: Uuid,
    farm: Uuid,
  ) -> Result<Option<Farm>, AccessError> {
    self.authorized(actor, farm, Permission::Read, |tx| Ok(get(tx, farm)?))
  }

  /// Edits the authorized farm if its current values match the expected snapshot.
  ///
  /// # Errors
  ///
  /// Returns an error if access or storage fails, or the farm is missing or stale.
  pub fn edit_farm_as(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    expected: &Farm,
    details: &FarmDetails,
  ) -> Result<(), EditError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      if expected.id != farm {
        return Err(EditError::NotFound);
      }
      edit(tx, expected, details)
    })
  }
}

/// Applies an edit against the expected snapshot and skips writes when the details match.
fn edit(
  connection: &Connection,
  expected: &Farm,
  details: &FarmDetails,
) -> Result<(), EditError> {
  let current = get(connection, expected.id)?.ok_or(EditError::NotFound)?;
  if current != *expected {
    return Err(EditError::Conflict);
  }
  if &current.details != details {
    connection.execute(
            "UPDATE farms SET name = ?2, location = ?3, total_area = ?4, unit_of_area = ?5 WHERE id = ?1",
            params![expected.id.to_string(), details.name, encode_position(details.location)?, details.area.amount, details.area.unit.as_str()],
        )?;
  }
  Ok(())
}

/// Reads and validates a farm row by ID, returning `None` when absent.
fn get(connection: &Connection, id: Uuid) -> rusqlite::Result<Option<Farm>> {
  connection
        .query_row(
            "SELECT id, name, location, total_area, unit_of_area FROM farms WHERE id = ?1",
            [id.to_string()],
            decode,
        )
        .optional()
}

/// Validates a stored farm ID, name, position, and area.
fn decode(row: &Row<'_>) -> rusqlite::Result<Farm> {
  let id = read_uuid_v7(row, 0)?;
  let location = serde_json::from_str(&row.get::<_, String>(2)?)
    .map_err(|_| invalid_column(2, Type::Text, "invalid farm location"))?;
  let unit = UnitOfArea::parse(&row.get::<_, String>(4)?)
    .ok_or_else(|| invalid_column(4, Type::Text, "invalid area unit"))?;
  let area = Area::new(row.get(3)?, unit)
    .ok_or_else(|| invalid_column(3, Type::Real, "invalid area"))?;
  let details = FarmDetails::new(&row.get::<_, String>(1)?, location, area)
    .ok_or_else(|| invalid_column(1, Type::Text, "invalid farm name"))?;
  Ok(Farm { id, details })
}

/// Serializes a farm position as a coordinate array for SQLite storage.
fn encode_position(position: Position) -> rusqlite::Result<String> {
  serde_json::to_string(&position)
    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}
