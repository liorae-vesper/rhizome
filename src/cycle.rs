//! Crop cycle periods and farm-scoped lifecycle actions.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, Permission},
  geometry::{Geometry, Polygon},
  storage::{
    decode_geometry, encode_geometry, invalid_column, read_timestamp,
    read_uuid_v7, timestamp_text,
  },
};

/// The lifecycle state implied by planting and finishing dates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CycleStatus {
  /// The crop has yet to be planted.
  Planned,
  /// The crop has been planted and the cycle is open.
  Active,
  /// The cycle has a recorded finish.
  Completed,
}

/// An inclusive cycle period with a finish only when a start exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CyclePeriod {
  /// The recorded planting time.
  started: Option<DateTime<Utc>>,
  /// The recorded finish time.
  ended: Option<DateTime<Utc>>,
}

impl CyclePeriod {
  /// Creates a period when any finish has a start and is at or after it.
  pub fn new(
    started: Option<DateTime<Utc>>,
    ended: Option<DateTime<Utc>>,
  ) -> Option<Self> {
    if ended.is_some_and(|end| started.is_none_or(|start| end < start)) {
      return None;
    }
    Some(Self { started, ended })
  }

  /// Returns the start and finish instants in that order.
  pub fn bounds(self) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    (self.started, self.ended)
  }

  /// Derives the cycle status from its recorded dates.
  pub fn status(self) -> CycleStatus {
    match (self.started, self.ended) {
      (None, _) => CycleStatus::Planned,
      (Some(_), None) => CycleStatus::Active,
      (Some(_), Some(_)) => CycleStatus::Completed,
    }
  }

  /// Checks whether a timestamp falls in a started period including its endpoints.
  pub(crate) fn includes(self, at: DateTime<Utc>) -> bool {
    self.started.is_some_and(|start| at >= start)
      && self.ended.is_none_or(|end| at <= end)
  }

  /// Checks for temporal overlap while treating missing bounds as unbounded.
  fn overlaps(self, other: Self) -> bool {
    self
      .started
      .is_none_or(|start| other.ended.is_none_or(|end| start <= end))
      && other
        .started
        .is_none_or(|start| self.ended.is_none_or(|end| start <= end))
  }
}

/// The editable species, land, and period of a cycle.
#[derive(Clone, Debug, PartialEq)]
pub struct CycleDetails {
  /// The species grown during the cycle.
  pub species: Uuid,
  /// The polygon occupied by the crop.
  pub occupied_land: Polygon,
  /// The validated lifecycle period.
  pub period: CyclePeriod,
}

/// The species, land, and start time for a new planting.
#[derive(Clone, Debug, PartialEq)]
pub struct Planting {
  /// The species to plant.
  pub species: Uuid,
  /// The polygon occupied by the crop.
  pub occupied_land: Polygon,
  /// The planting time.
  pub at: DateTime<Utc>,
}

/// A persisted crop cycle snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct Cycle {
  /// The cycle identifier.
  pub id: Uuid,
  /// The plot where the cycle takes place.
  pub plot: Uuid,
  /// Current editable values.
  pub details: CycleDetails,
  /// Whether compatible cycles may overlap this cycle.
  pub intercropping: bool,
}

/// Optional filters for a farm's cycles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CycleFilter {
  /// Limits results to one plot.
  pub plot: Option<Uuid>,
  /// Limits results to one species.
  pub species: Option<Uuid>,
  /// Limits results to one lifecycle status.
  pub status: Option<CycleStatus>,
}

/// Crop cycles in identifier order and the cursor for the next page.
pub type CyclePage = (Vec<Cycle>, Option<Uuid>);

/// A crop cycle action failure.
#[derive(Debug, thiserror::Error)]
pub enum CycleError {
  /// The cycle is missing, deleted, or outside the farm.
  #[error("cycle not found")]
  NotFound,
  /// The plot or species is absent from the farm.
  #[error("cycle plot or species not found in the farm")]
  InvalidReference,
  /// The expected snapshot is stale.
  #[error("cycle snapshot is stale")]
  Conflict,
  /// The revision clears a recorded date or ends before planting.
  #[error("invalid cycle period change")]
  InvalidPeriod,
  /// Only active cycles can finish.
  #[error("only an active cycle can be finished")]
  NotActive,
  /// The plot is resting and cannot start a cycle.
  #[error("cannot plant on a resting plot")]
  RestingPlot,
  /// The plot boundary or occupied land has invalid topology.
  #[error("invalid plot boundary or occupied land topology")]
  InvalidTopology,
  /// The occupied land extends outside the known boundary.
  #[error("occupied land lies outside the plot boundary")]
  OutsideBoundary,
  /// Overlapping cycles must both allow intercropping.
  #[error("overlapping cycles require intercropping")]
  Overlap,
  /// A recorded activity or harvest falls outside the proposed period.
  #[error("cycle period excludes an existing activity or harvest")]
  ExcludesRecord,
  /// A live activity, harvest, or active task prevents deletion.
  #[error("cycle has dependent activities, harvests, or active tasks")]
  HasDependents,
  /// The requested page size is out of range.
  #[error("cycle page size must be between 1 and 200")]
  InvalidPageSize,
  /// Farm authorization failed.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// SQLite failed or returned invalid data.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

/// Selects live cycles on live plots within a farm.
const CYCLES: &str = "SELECT c.id, c.plot_id, c.species_id, c.occupied_land, c.started_at, c.ended_at, c.intercropping
FROM cycles c JOIN plots p ON p.id = c.plot_id WHERE p.farm_id = ?1 AND p.deleted = 0 AND c.deleted = 0";

impl Database {
  /// Registers a crop cycle on an authorized farm plot.
  ///
  /// # Errors
  ///
  /// Returns an error if references, land, status, overlap, permissions, or storage are invalid.
  pub fn register_cycle(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    plot: Uuid,
    details: CycleDetails,
    intercropping: bool,
  ) -> Result<Cycle, CycleError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let cycle = Cycle { id: Uuid::now_v7(), plot, details, intercropping };
      validate_land(tx, farm, &cycle, None)?;
      let period = cycle.details.period;
      tx.execute(
        "INSERT INTO cycles (id, plot_id, species_id, occupied_land, started_at, ended_at, intercropping) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![cycle.id.to_string(), plot.to_string(), cycle.details.species.to_string(), encode_geometry(&land_geometry(&cycle.details.occupied_land))?, period.started.map(timestamp_text), period.ended.map(timestamp_text), intercropping],
      )?;
      Ok(cycle)
    })
  }

  /// Registers an active cycle with the supplied planting time.
  ///
  /// # Errors
  ///
  /// Returns an error if cycle registration fails.
  pub fn plant(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    plot: Uuid,
    input: Planting,
    intercropping: bool,
  ) -> Result<Cycle, CycleError> {
    self.register_cycle(
      actor,
      farm,
      plot,
      CycleDetails {
        species: input.species,
        occupied_land: input.occupied_land,
        period: CyclePeriod {
          started: Some(input.at),
          ended: None,
        },
      },
      intercropping,
    )
  }

  /// Reads a live cycle from the authorized farm.
  ///
  /// # Errors
  ///
  /// Returns an error if the cycle is absent or authorization or storage fails.
  pub fn get_cycle(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Cycle, CycleError> {
    self.authorized(actor, farm, Permission::Read, |tx| get(tx, farm, id))
  }

  /// Lists matching farm cycles in identifier order from an exclusive cursor.
  ///
  /// # Errors
  ///
  /// Returns an error if the page size is invalid or authorization or storage fails.
  pub fn list_cycles(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    filter: CycleFilter,
    limit: u16,
    after: Option<Uuid>,
  ) -> Result<CyclePage, CycleError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      if !(1..=200).contains(&limit) { return Err(CycleError::InvalidPageSize); }
      let (started, ended) = match filter.status {
        Some(CycleStatus::Planned) => (Some(false), Some(false)),
        Some(CycleStatus::Active) => (Some(true), Some(false)),
        Some(CycleStatus::Completed) => (Some(true), Some(true)),
        None => (None, None),
      };
      let sql = format!("{CYCLES} AND (?2 IS NULL OR c.plot_id = ?2) AND (?3 IS NULL OR c.species_id = ?3)
        AND (?4 IS NULL OR (c.started_at IS NOT NULL) = ?4) AND (?5 IS NULL OR (c.ended_at IS NOT NULL) = ?5)
        AND (?6 IS NULL OR c.id > ?6) ORDER BY c.id LIMIT ?7");
      let mut query = tx.prepare(&sql)?;
      let mut page = query.query_map(params![farm.to_string(), filter.plot.map(|id| id.to_string()), filter.species.map(|id| id.to_string()), started, ended, after.map(|id| id.to_string()), limit + 1], decode)?.collect::<rusqlite::Result<Vec<_>>>()?;
      let next = if page.len() > usize::from(limit) { page.pop(); page.last().map(|cycle| cycle.id) } else { None };
      Ok((page, next))
    })
  }

  /// Edits a cycle's species, land, or dates against its expected snapshot.
  ///
  /// # Errors
  ///
  /// Returns an error for stale snapshots, invalid values, or authorization or storage failure.
  pub fn edit_cycle(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    expected: &Cycle,
    details: &CycleDetails,
  ) -> Result<(), CycleError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let current = get(tx, farm, expected.id)?;
      if &current != expected { return Err(CycleError::Conflict); }
      let previous = current.details.period;
      let period = details.period;
      if (previous.started.is_some() && period.started.is_none()) || (previous.ended.is_some() && period.ended.is_none()) {
        return Err(CycleError::InvalidPeriod);
      }
      let revised = Cycle { details: details.clone(), ..current };
      validate_land(tx, farm, &revised, Some(previous))?;
      ensure_records_within(tx, revised.id, period)?;
      tx.execute(
        "UPDATE cycles SET species_id = ?2, occupied_land = ?3, started_at = ?4, ended_at = ?5 WHERE id = ?1",
        params![revised.id.to_string(), details.species.to_string(), encode_geometry(&land_geometry(&details.occupied_land))?, period.started.map(timestamp_text), period.ended.map(timestamp_text)],
      )?;
      Ok(())
    })
  }

  /// Finishes an active cycle while keeping its activities and harvests within the period.
  ///
  /// # Errors
  ///
  /// Returns an error if the finish is invalid, the cycle is absent, or authorization or storage fails.
  pub fn finish_cycle(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
    finished: DateTime<Utc>,
  ) -> Result<(), CycleError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let current = get(tx, farm, id)?.details.period;
      if current.status() != CycleStatus::Active {
        return Err(CycleError::NotActive);
      }
      let period = CyclePeriod::new(current.started, Some(finished))
        .ok_or(CycleError::InvalidPeriod)?;
      ensure_records_within(tx, id, period)?;
      tx.execute(
        "UPDATE cycles SET ended_at = ?2 WHERE id = ?1",
        params![id.to_string(), timestamp_text(finished)],
      )?;
      Ok(())
    })
  }

  /// Soft-deletes a cycle that has no live activities, harvests, or active tasks.
  ///
  /// # Errors
  ///
  /// Returns an error if the cycle has dependents, is absent, or authorization or storage fails.
  pub fn delete_cycle(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<(), CycleError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      get(tx, farm, id)?;
      let affected = tx.execute(
        "UPDATE cycles SET deleted = 1 WHERE id = ?1
         AND NOT EXISTS (SELECT 1 FROM activities WHERE cycle_id = ?1 AND deleted = 0)
         AND NOT EXISTS (SELECT 1 FROM harvests WHERE cycle_id = ?1 AND deleted = 0)
         AND NOT EXISTS (SELECT 1 FROM tasks WHERE cycle_id = ?1 AND deleted = 0 AND status IN ('Planned', 'InProgress'))",
        [id.to_string()],
      )?;
      if affected == 0 { return Err(CycleError::HasDependents); }
      Ok(())
    })
  }
}

/// Reads and decodes a live cycle in the specified farm.
pub(crate) fn get(
  tx: &Connection,
  farm: Uuid,
  id: Uuid,
) -> Result<Cycle, CycleError> {
  tx.query_row(
    &format!("{CYCLES} AND c.id = ?2"),
    params![farm.to_string(), id.to_string()],
    decode,
  )
  .optional()?
  .ok_or(CycleError::NotFound)
}

/// Decodes a persisted cycle snapshot.
fn decode(row: &Row<'_>) -> rusqlite::Result<Cycle> {
  Ok(Cycle {
    id: read_uuid_v7(row, 0)?,
    plot: read_uuid_v7(row, 1)?,
    details: CycleDetails {
      species: read_uuid_v7(row, 2)?,
      occupied_land: read_land(row, 3)?,
      period: read_period(row, 4, 5)?,
    },
    intercropping: row.get(6)?,
  })
}

/// Validates a period decoded from two optional SQLite timestamps.
fn read_period(
  row: &Row<'_>,
  start: usize,
  end: usize,
) -> rusqlite::Result<CyclePeriod> {
  CyclePeriod::new(read_timestamp(row, start)?, read_timestamp(row, end)?)
    .ok_or_else(|| {
      invalid_column(end, Type::Text, "invalid stored cycle period")
    })
}

/// Reads occupied land as a polygon.
fn read_land(row: &Row<'_>, index: usize) -> rusqlite::Result<Polygon> {
  match decode_geometry(row, index)? {
    Geometry::Polygon { coordinates } => Ok(coordinates),
    _ => Err(invalid_column(
      index,
      Type::Text,
      "occupied land must be a polygon",
    )),
  }
}

/// Wraps occupied land for geometry operations and storage.
fn land_geometry(land: &Polygon) -> Geometry {
  Geometry::Polygon {
    coordinates: land.clone(),
  }
}

/// Checks scoped references, planting status, containment, and intercropping.
fn validate_land(
  tx: &Connection,
  farm: Uuid,
  cycle: &Cycle,
  previous: Option<CyclePeriod>,
) -> Result<(), CycleError> {
  let plot =
    crate::plot::get(tx, farm, cycle.plot).map_err(|error| match error {
      crate::plot::PlotError::Storage(error) => CycleError::Storage(error),
      _ => CycleError::InvalidReference,
    })?;
  if !tx.prepare("SELECT 1 FROM farm_species f JOIN species s ON s.id = f.species_id WHERE f.farm_id = ?1 AND s.id = ?2 AND s.deleted = 0")?
    .exists(params![farm.to_string(), cycle.details.species.to_string()])? {
    return Err(CycleError::InvalidReference);
  }
  let period = cycle.details.period;
  if plot.details.status() == crate::plot::PlotStatus::Resting
    && period.started.is_some()
    && previous.is_none_or(|old| old.started.is_none())
  {
    return Err(CycleError::RestingPlot);
  }
  let land = land_geometry(&cycle.details.occupied_land);
  if !land.is_valid() {
    return Err(CycleError::InvalidTopology);
  }
  if !(period.ended.is_some()
    && previous.is_some_and(|old| old.ended.is_some()))
  {
    let polygons = plot.details.boundary();
    let boundary = Geometry::MultiPolygon {
      coordinates: polygons.to_vec(),
    };
    if !boundary.is_valid() {
      return Err(CycleError::InvalidTopology);
    }
    if polygons.iter().any(|polygon| !polygon.rings().is_empty())
      && !cycle.details.occupied_land.rings().is_empty()
      && !boundary.contains(&land)
    {
      return Err(CycleError::OutsideBoundary);
    }
  }
  ensure_no_overlap(tx, cycle, &land)
}

/// Rejects simultaneous interior overlap when either cycle disallows intercropping.
fn ensure_no_overlap(
  tx: &Connection,
  cycle: &Cycle,
  land: &Geometry,
) -> Result<(), CycleError> {
  let mut query = tx.prepare("SELECT occupied_land, started_at, ended_at, intercropping FROM cycles WHERE plot_id = ?1 AND id <> ?2 AND deleted = 0")?;
  let mut rows =
    query.query(params![cycle.plot.to_string(), cycle.id.to_string()])?;
  while let Some(row) = rows.next()? {
    let other = read_period(row, 1, 2)?;
    if cycle.details.period.overlaps(other)
      && !(cycle.intercropping && row.get::<_, bool>(3)?)
      && land.interior_intersects(&land_geometry(&read_land(row, 0)?))
    {
      return Err(CycleError::Overlap);
    }
  }
  Ok(())
}

/// Checks each retained activity and harvest against the proposed period.
fn ensure_records_within(
  tx: &Connection,
  id: Uuid,
  period: CyclePeriod,
) -> Result<(), CycleError> {
  let mut query = tx.prepare(
    "SELECT occurred_at FROM activities WHERE cycle_id = ?1 AND deleted = 0
     UNION ALL SELECT harvested_at FROM harvests WHERE cycle_id = ?1 AND deleted = 0",
  )?;
  let mut rows = query.query([id.to_string()])?;
  while let Some(row) = rows.next()? {
    if !read_timestamp(row, 0)?.is_some_and(|at| period.includes(at)) {
      return Err(CycleError::ExcludesRecord);
    }
  }
  Ok(())
}
