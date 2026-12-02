//! Exact harvest quantities and farm-scoped harvest actions.

use bigdecimal::{BigDecimal, ToPrimitive, Zero};
use chrono::{DateTime, Utc};
use num_integer::Integer;
use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, Permission},
  cycle::{self, CycleError, CycleStatus},
  storage::{
    invalid_column, read_decimal, read_timestamp, read_uuid_v7, timestamp_text,
  },
};

/// The unit used to record harvested yield.
#[derive(
  Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize,
)]
pub enum UnitOfYield {
  /// Grams of mass.
  Grams,
  /// Kilograms of mass.
  Kilograms,
  /// Metric tonnes of mass.
  Tonnes,
  /// Avoirdupois pounds of mass.
  Pounds,
  /// US short tons of mass.
  UsShortTons,
  /// Liters of volume.
  Liters,
  /// US liquid gallons of volume.
  UsGallons,
  /// US bushels of volume.
  UsBushels,
  /// Individual items.
  Units,
  /// Groups of twelve items.
  Dozens,
}

/// Defines the independent dimensions supported by yield conversions.
#[derive(PartialEq, Eq)]
enum Dimension {
  Mass,
  Volume,
  Count,
}

impl UnitOfYield {
  /// Returns the stable unit label used by harvests and lots.
  pub(crate) fn label(self) -> &'static str {
    match self {
      Self::Grams => "Grams",
      Self::Kilograms => "Kilograms",
      Self::Tonnes => "Tonnes",
      Self::Pounds => "Pounds",
      Self::UsShortTons => "UsShortTons",
      Self::Liters => "Liters",
      Self::UsGallons => "UsGallons",
      Self::UsBushels => "UsBushels",
      Self::Units => "Units",
      Self::Dozens => "Dozens",
    }
  }

  /// Returns an exact integer conversion factor on a common scale within its dimension.
  fn factor(self) -> (Dimension, u64) {
    match self {
      Self::Grams => (Dimension::Mass, 100_000),
      Self::Kilograms => (Dimension::Mass, 100_000_000),
      Self::Tonnes => (Dimension::Mass, 100_000_000_000),
      Self::Pounds => (Dimension::Mass, 45_359_237),
      Self::UsShortTons => (Dimension::Mass, 90_718_474_000),
      Self::Liters => (Dimension::Volume, 100_000_000_000),
      Self::UsGallons => (Dimension::Volume, 378_541_178_400),
      Self::UsBushels => (Dimension::Volume, 3_523_907_016_688),
      Self::Units => (Dimension::Count, 1),
      Self::Dozens => (Dimension::Count, 12),
    }
  }
}

/// A strictly positive decimal quantity with an explicit yield unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Yield {
  /// The exact recorded quantity.
  amount: BigDecimal,
  /// The unit used to interpret the quantity.
  unit: UnitOfYield,
}

/// A yield conversion failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ConversionError {
  /// The units belong to different measurement dimensions.
  #[error("yield units have incompatible dimensions")]
  IncompatibleUnits,
  /// The exact result has an infinite decimal expansion.
  #[error("yield conversion has a non-terminating decimal expansion")]
  NonTerminatingDecimal,
  /// The exact result exceeds the representable scale range.
  #[error("yield conversion exceeds the supported decimal scale")]
  ScaleOverflow,
}

impl Yield {
  /// Creates a yield when the decimal amount is strictly positive.
  pub fn new(amount: BigDecimal, unit: UnitOfYield) -> Option<Self> {
    (amount > BigDecimal::zero()).then_some(Self { amount, unit })
  }

  /// Returns the exact quantity.
  pub fn amount(&self) -> &BigDecimal {
    &self.amount
  }

  /// Returns the recorded unit.
  pub fn unit(&self) -> UnitOfYield {
    self.unit
  }

  /// Converts this yield to another unit without rounding.
  ///
  /// # Errors
  ///
  /// Returns an error for incompatible units, repeating decimals, or unrepresentable scales.
  pub fn convert_to(
    &self,
    target: UnitOfYield,
  ) -> Result<Self, ConversionError> {
    let (dimension, from) = self.unit.factor();
    let (target_dimension, to) = target.factor();
    if dimension != target_dimension {
      return Err(ConversionError::IncompatibleUnits);
    }
    let (coefficient, scale) = self.amount.as_bigint_and_exponent();
    let numerator = coefficient * from;
    let denominator = bigdecimal::num_bigint::BigInt::from(to);
    let gcd = numerator.gcd(&denominator);
    let mut remainder = (&denominator / &gcd)
      .to_u64()
      .ok_or(ConversionError::ScaleOverflow)?;
    let twos = remainder.trailing_zeros();
    remainder >>= twos;
    let mut fives = 0;
    while remainder.is_multiple_of(5) {
      remainder /= 5;
      fives += 1;
    }
    if remainder != 1 {
      return Err(ConversionError::NonTerminatingDecimal);
    }
    let places = twos.max(fives);
    let scale = scale
      .checked_add(i64::from(places))
      .ok_or(ConversionError::ScaleOverflow)?;
    let exact = (numerator / gcd)
      * bigdecimal::num_bigint::BigInt::from(2).pow(places - twos)
      * bigdecimal::num_bigint::BigInt::from(5).pow(places - fives);
    Ok(Self {
      amount: BigDecimal::new(exact, scale),
      unit: target,
    })
  }

  /// Projects the quantity into the schema's auxiliary floating-point column.
  fn approximate_amount(&self) -> f64 {
    self.amount.to_f64().unwrap_or(f64::MAX).min(f64::MAX)
  }
}

/// The editable yield and time of a harvest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarvestDetails {
  /// The exact harvested quantity and unit.
  pub yield_amount: Yield,
  /// The time the crop was harvested.
  pub harvested_at: DateTime<Utc>,
}

/// A persisted harvest snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Harvest {
  /// The harvest identifier.
  pub id: Uuid,
  /// The cycle that produced the yield.
  pub cycle: Uuid,
  /// Current editable values.
  pub details: HarvestDetails,
}

/// Harvests in ascending identifier order and the next cursor, when present.
pub type HarvestPage = (Vec<Harvest>, Option<Uuid>);

/// A harvest action failure.
#[derive(Debug, thiserror::Error)]
pub enum HarvestError {
  /// The harvest or referenced cycle is missing or outside the farm.
  #[error("harvest or cycle not found")]
  NotFound,
  /// The current harvest differs from the expected snapshot.
  #[error("harvest snapshot is stale")]
  Conflict,
  /// Harvest registration requires an active cycle.
  #[error("a harvest can only be registered for an active cycle")]
  InactiveCycle,
  /// The harvest time falls outside the inclusive cycle period.
  #[error("harvest time lies outside the cycle period")]
  OutsidePeriod,
  /// A lot has already been allocated from the harvest.
  #[error("harvest has allocated lots")]
  HasLots,
  /// The page size is outside the supported range.
  #[error("harvest page size must be between 1 and 200")]
  InvalidPageSize,
  /// Farm authorization failed.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// SQLite failed or returned invalid data.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

/// Selects live harvests on live cycles and plots within a farm.
const HARVESTS: &str = "SELECT h.id, h.cycle_id, h.amount_decimal, h.unit_of_yield, h.harvested_at
FROM harvests h JOIN cycles c ON c.id = h.cycle_id JOIN plots p ON p.id = c.plot_id
WHERE p.farm_id = ?1 AND p.deleted = 0 AND c.deleted = 0 AND h.deleted = 0";

impl Database {
  /// Records a harvest during an active cycle.
  ///
  /// # Errors
  ///
  /// Returns an error for unavailable cycles, invalid harvest times, or authorization or storage failure.
  pub fn register_harvest(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    cycle: Uuid,
    details: HarvestDetails,
  ) -> Result<Harvest, HarvestError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      ensure_period(tx, farm, cycle, details.harvested_at, true)?;
      let id = Uuid::now_v7();
      let amount = &details.yield_amount;
      tx.execute(
        "INSERT INTO harvests (id, cycle_id, amount, unit_of_yield, harvested_at, amount_decimal) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id.to_string(), cycle.to_string(), amount.approximate_amount(), amount.unit().label(), timestamp_text(details.harvested_at), amount.amount().to_string()],
      )?;
      Ok(Harvest { id, cycle, details })
    })
  }

  /// Reads a harvest scoped to an authorized farm.
  ///
  /// # Errors
  ///
  /// Returns an error if the harvest is absent or authorization or storage fails.
  pub fn get_harvest(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Harvest, HarvestError> {
    self.authorized(actor, farm, Permission::Read, |tx| get(tx, farm, id))
  }

  /// Lists farm harvests by ID with an optional cycle filter and exclusive cursor.
  ///
  /// # Errors
  ///
  /// Returns an error if the page size is invalid or authorization or storage fails.
  pub fn list_harvests(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    cycle: Option<Uuid>,
    limit: u16,
    after: Option<Uuid>,
  ) -> Result<HarvestPage, HarvestError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      if !(1..=200).contains(&limit) { return Err(HarvestError::InvalidPageSize); }
      let sql = format!("{HARVESTS} AND (?2 IS NULL OR h.cycle_id = ?2) AND (?3 IS NULL OR h.id > ?3) ORDER BY h.id LIMIT ?4");
      let mut query = tx.prepare(&sql)?;
      let mut page = query.query_map(params![farm.to_string(), cycle.map(|id| id.to_string()), after.map(|id| id.to_string()), limit + 1], decode)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
      let next = if page.len() > usize::from(limit) { page.pop(); page.last().map(|harvest| harvest.id) } else { None };
      Ok((page, next))
    })
  }

  /// Edits an unallocated harvest against an expected snapshot within its cycle period.
  ///
  /// # Errors
  ///
  /// Returns an error for stale or allocated harvests, invalid dates, or authorization or storage failure.
  pub fn edit_harvest(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    expected: &Harvest,
    details: &HarvestDetails,
  ) -> Result<(), HarvestError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let current = get(tx, farm, expected.id)?;
      if &current != expected { return Err(HarvestError::Conflict); }
      ensure_period(tx, farm, current.cycle, details.harvested_at, false)?;
      let amount = &details.yield_amount;
      let affected = tx.execute(
        "UPDATE harvests SET amount = ?2, unit_of_yield = ?3, harvested_at = ?4, amount_decimal = ?5 WHERE id = ?1
         AND NOT EXISTS (SELECT 1 FROM stock_items WHERE harvest_id = ?1)",
        params![current.id.to_string(), amount.approximate_amount(), amount.unit().label(), timestamp_text(details.harvested_at), amount.amount().to_string()],
      )?;
      ensure_unallocated(affected)
    })
  }

  /// Soft-deletes a harvest with no allocated lots.
  ///
  /// # Errors
  ///
  /// Returns an error if the harvest is absent, has lots, or authorization or storage fails.
  pub fn delete_harvest(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<(), HarvestError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      get(tx, farm, id)?;
      let affected = tx.execute(
        "UPDATE harvests SET deleted = 1 WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM stock_items WHERE harvest_id = ?1)",
        [id.to_string()],
      )?;
      ensure_unallocated(affected)
    })
  }
}

/// Reads the live harvest snapshot used by harvest and lot actions.
pub(crate) fn get(
  tx: &Connection,
  farm: Uuid,
  id: Uuid,
) -> Result<Harvest, HarvestError> {
  tx.query_row(
    &format!("{HARVESTS} AND h.id = ?2"),
    params![farm.to_string(), id.to_string()],
    decode,
  )
  .optional()?
  .ok_or(HarvestError::NotFound)
}

/// Decodes authoritative decimal yield, its unit, and the harvest timestamp.
fn decode(row: &Row<'_>) -> rusqlite::Result<Harvest> {
  let id = read_uuid_v7(row, 0)?;
  let cycle = read_uuid_v7(row, 1)?;
  let amount = read_decimal(row, 2)?;
  let unit =
    serde::Deserialize::deserialize(serde::de::value::StrDeserializer::<
      serde::de::value::Error,
    >::new(&row.get::<_, String>(3)?))
    .map_err(|_| invalid_column(3, Type::Text, "invalid harvest unit"))?;
  let yield_amount = Yield::new(amount, unit)
    .ok_or_else(|| invalid_column(2, Type::Text, "invalid harvest yield"))?;
  let harvested_at = read_timestamp(row, 4)?.ok_or_else(|| {
    invalid_column(4, Type::Text, "missing harvest timestamp")
  })?;
  Ok(Harvest {
    id,
    cycle,
    details: HarvestDetails {
      yield_amount,
      harvested_at,
    },
  })
}

/// Checks that the harvest belongs to the cycle period and optionally requires planting to remain active.
fn ensure_period(
  tx: &Connection,
  farm: Uuid,
  id: Uuid,
  at: DateTime<Utc>,
  require_active: bool,
) -> Result<(), HarvestError> {
  let period = cycle::get(tx, farm, id)
    .map_err(|error| match error {
      CycleError::Storage(error) => HarvestError::Storage(error),
      _ => HarvestError::NotFound,
    })?
    .details
    .period;
  if require_active && period.status() != CycleStatus::Active {
    return Err(HarvestError::InactiveCycle);
  }
  if !period.includes(at) {
    return Err(HarvestError::OutsidePeriod);
  }
  Ok(())
}

/// Distinguishes a protected harvest from a successful scoped update.
fn ensure_unallocated(affected: usize) -> Result<(), HarvestError> {
  if affected == 0 {
    Err(HarvestError::HasLots)
  } else {
    Ok(())
  }
}
