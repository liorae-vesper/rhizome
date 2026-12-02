//! Immutable crop activities and transactional journal corrections.

mod journal;

pub use journal::{
  Disposition, InputSource, InputUse, Journal, JournalError, Labor, Money,
  Output, Quantity, StockLink,
};

use std::time::SystemTime;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, Permission},
  cycle::{self, CycleError},
  inventory::{self, InventoryError, LedgerEntry, MovementKind, StockKind},
  names::trim_name,
  storage::{
    invalid_column, read_optional_uuid, read_timestamp, read_uuid_v7,
    timestamp_text,
  },
};

/// The category inferred from an activity's recorded event text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EventType {
  /// Preparing soil for a crop.
  SoilPreparation,
  /// Sowing crop seeds.
  Sowing,
  /// Planting a crop.
  Planting,
  /// Transplanting an established plant.
  Transplanting,
  /// Applying water.
  Irrigation,
  /// Applying fertilizer.
  Fertilization,
  /// Removing weeds.
  Weeding,
  /// Pruning plants.
  Pruning,
  /// Managing pests.
  PestControl,
  /// Harvesting the crop.
  Harvesting,
  /// A custom event preserved as recorded.
  Unknown(String),
}

impl EventType {
  /// Recognizes known event names without discarding custom event text.
  pub fn from_text(value: &str) -> Self {
    match trim_name(value).to_lowercase().as_str() {
      "soil preparation" | "soil_preparation" | "soil-preparation"
      | "soilpreparation" => Self::SoilPreparation,
      "sowing" => Self::Sowing,
      "planting" => Self::Planting,
      "transplanting" => Self::Transplanting,
      "irrigation" => Self::Irrigation,
      "fertilization" => Self::Fertilization,
      "weeding" => Self::Weeding,
      "pruning" => Self::Pruning,
      "pest control" | "pest_control" | "pest-control" | "pestcontrol" => {
        Self::PestControl
      }
      "harvesting" => Self::Harvesting,
      _ => Self::Unknown(value.to_owned()),
    }
  }
}

/// An activity to record on a crop cycle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActivityInput {
  /// The crop cycle where the event occurred.
  pub cycle: Uuid,
  /// The event description.
  pub event: String,
  /// The occurrence time.
  pub occurred_at: DateTime<Utc>,
  /// Structured field notes.
  pub journal: Journal,
}

/// A persisted activity snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Activity {
  /// The activity identifier.
  pub id: Uuid,
  /// The crop cycle where the event occurred.
  pub cycle: Uuid,
  /// The recorded event description.
  pub event: String,
  /// The occurrence time.
  pub occurred_at: DateTime<Utc>,
  /// The recorded journal.
  pub journal: Journal,
}

impl Activity {
  /// Returns the category inferred from the recorded event description.
  pub fn event_type(&self) -> EventType {
    EventType::from_text(&self.event)
  }
}

/// A recorded replacement or retraction of an activity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Correction {
  /// The superseded activity.
  pub original: Uuid,
  /// The replacement activity, when one was recorded.
  pub replacement: Option<Uuid>,
  /// The recorded explanation.
  pub reason: String,
  /// The identity that recorded the correction.
  pub actor: String,
  /// The time the correction was recorded.
  pub recorded_at: DateTime<Utc>,
}

/// An activity action failure.
#[derive(Debug, thiserror::Error)]
pub enum ActivityError {
  /// The activity or its cycle is missing or outside the farm.
  #[error("activity or cycle not found")]
  NotFound,
  /// The event text is blank.
  #[error("activity event cannot be blank")]
  BlankEvent,
  /// The correction reason is blank.
  #[error("correction reason cannot be blank")]
  BlankReason,
  /// The activity falls outside its cycle period.
  #[error("activity time lies outside the cycle period")]
  OutsidePeriod,
  /// A correction attempts to change the activity's cycle.
  #[error("a replacement must belong to the original cycle")]
  WrongCycle,
  /// The activity has already been superseded or retracted.
  #[error("activity has already been corrected")]
  Conflict,
  /// A link references the wrong stock or does not match its name and unit.
  #[error("invalid journal input stock link")]
  InvalidStockLink,
  /// A journal field is invalid.
  #[error(transparent)]
  Journal(#[from] JournalError),
  /// Stock could not be updated.
  #[error(transparent)]
  Inventory(#[from] InventoryError),
  /// Farm authorization failed.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// SQLite failed or returned invalid data.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

/// Selects live activities on live cycles and plots within a farm.
const ACTIVITIES: &str = "SELECT a.id, a.cycle_id, a.event, a.occurred_at, a.journal
FROM activities a JOIN cycles c ON c.id = a.cycle_id JOIN plots p ON p.id = c.plot_id
WHERE p.farm_id = ?1 AND p.deleted = 0 AND c.deleted = 0 AND a.deleted = 0";

impl Database {
  /// Records an activity and consumes any linked inventory atomically.
  ///
  /// # Errors
  ///
  /// Returns an error for unavailable cycles, invalid journals or stock, or authorization or storage failure.
  pub fn record_activity(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    input: ActivityInput,
  ) -> Result<Activity, ActivityError> {
    self
      .authorized(actor, farm, Permission::Write, |tx| record(tx, farm, input))
  }

  /// Reads an activity within a farm, including superseded entries.
  ///
  /// # Errors
  ///
  /// Returns an error if the activity is absent or authorization or storage fails.
  pub fn get_activity(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Activity, ActivityError> {
    self.authorized(actor, farm, Permission::Read, |tx| get(tx, farm, id))
  }

  /// Lists current cycle activities in occurrence time and identifier order.
  ///
  /// # Errors
  ///
  /// Returns an error if the cycle is absent or authorization or storage fails.
  pub fn list_activities(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Vec<Activity>, ActivityError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      cycle::get(tx, farm, id).map_err(cycle_error)?;
      Ok(current(tx, farm, Some(id), None)?)
    })
  }

  /// Replaces or retracts a current activity and reverses its stock consumption in one transaction.
  ///
  /// # Errors
  ///
  /// Returns an error for invalid corrections, unauthorized or missing records, or stock or storage failure.
  pub fn correct_activity(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
    reason: &str,
    replacement: Option<ActivityInput>,
  ) -> Result<Correction, ActivityError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let original = get(tx, farm, id)?;
      let reason = trim_name(reason);
      if reason.is_empty() { return Err(ActivityError::BlankReason); }
      if replacement.as_ref().is_some_and(|input| input.cycle != original.cycle) { return Err(ActivityError::WrongCycle); }
      if tx.prepare("SELECT 1 FROM activity_corrections WHERE original_id = ?1")?.exists([id.to_string()])? {
        return Err(ActivityError::Conflict);
      }
      let now = DateTime::<Utc>::from(SystemTime::now());
      apply_stock(tx, farm, &original, now, false)?;
      let replacement = replacement.map(|input| record(tx, farm, input).map(|activity| activity.id)).transpose()?;
      let actor = tx.query_row("SELECT rizoma_actor()", [], |row| row.get::<_, String>(0))?;
      tx.execute(
        "INSERT INTO activity_corrections (id, original_id, replacement_id, reason, actor, recorded_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![replacement.unwrap_or_else(Uuid::now_v7).to_string(), id.to_string(), replacement.map(|id| id.to_string()), reason, actor, timestamp_text(now)],
      )?;
      Ok(Correction { original: id, replacement, reason: reason.to_owned(), actor, recorded_at: now })
    })
  }

  /// Lists successive corrections beginning with the requested activity.
  ///
  /// # Errors
  ///
  /// Returns an error if the starting activity is absent or authorization or storage fails.
  pub fn activity_corrections(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Vec<Correction>, ActivityError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      get(tx, farm, id)?;
      let mut query = tx.prepare(
        "WITH RECURSIVE chain(id, depth) AS (
           SELECT ?1, 0 UNION ALL SELECT c.replacement_id, chain.depth + 1
           FROM activity_corrections c JOIN chain ON c.original_id = chain.id WHERE c.replacement_id IS NOT NULL
         ) SELECT c.original_id, c.replacement_id, c.reason, c.actor, c.recorded_at
           FROM activity_corrections c JOIN chain ON c.original_id = chain.id ORDER BY chain.depth",
      )?;
      Ok(query.query_map([id.to_string()], |row| Ok(Correction {
        original: read_uuid_v7(row, 0)?, replacement: read_optional_uuid(row, 1)?,
        reason: row.get(2)?, actor: row.get(3)?,
        recorded_at: read_timestamp(row, 4)?.ok_or_else(|| invalid_column(4, Type::Text, "missing correction time"))?,
      }))?.collect::<rusqlite::Result<_>>()?)
    })
  }
}

/// Records an activity inside an existing authorized write transaction.
pub(crate) fn record(
  tx: &Connection,
  farm: Uuid,
  input: ActivityInput,
) -> Result<Activity, ActivityError> {
  let period = cycle::get(tx, farm, input.cycle)
    .map_err(cycle_error)?
    .details
    .period;
  if !period.includes(input.occurred_at) {
    return Err(ActivityError::OutsidePeriod);
  }
  let event = trim_name(&input.event);
  if event.is_empty() {
    return Err(ActivityError::BlankEvent);
  }
  let activity = Activity {
    id: Uuid::now_v7(),
    cycle: input.cycle,
    event: event.to_owned(),
    occurred_at: input.occurred_at,
    journal: input.journal.validated()?,
  };
  let journal = serde_json::to_string(&activity.journal).map_err(|error| {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
  })?;
  tx.execute(
    "INSERT INTO activities (id, cycle_id, event, occurred_at, journal) VALUES (?1, ?2, ?3, ?4, ?5)",
    params![activity.id.to_string(), activity.cycle.to_string(), activity.event, timestamp_text(activity.occurred_at), journal],
  )?;
  apply_stock(tx, farm, &activity, activity.occurred_at, true)?;
  Ok(activity)
}

/// Reads a scoped activity without filtering superseded rows.
pub(crate) fn get(
  tx: &Connection,
  farm: Uuid,
  id: Uuid,
) -> Result<Activity, ActivityError> {
  tx.query_row(
    &format!("{ACTIVITIES} AND a.id = ?2"),
    params![farm.to_string(), id.to_string()],
    decode,
  )
  .optional()?
  .ok_or(ActivityError::NotFound)
}

/// Decodes persisted activity text, timestamp, and validated journal.
pub(crate) fn decode(row: &Row<'_>) -> rusqlite::Result<Activity> {
  let raw: String = row.get(2)?;
  let event = trim_name(&raw);
  if event.is_empty() {
    return Err(invalid_column(2, Type::Text, "blank stored activity event"));
  }
  let journal = match row.get::<_, Option<String>>(4)? {
    Some(value) => serde_json::from_str::<Journal>(&value)
      .map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
          4,
          Type::Text,
          Box::new(error),
        )
      })?
      .validated()
      .map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
          4,
          Type::Text,
          Box::new(error),
        )
      })?,
    None => Journal::default(),
  };
  Ok(Activity {
    id: read_uuid_v7(row, 0)?,
    cycle: read_uuid_v7(row, 1)?,
    event: event.to_owned(),
    occurred_at: read_timestamp(row, 3)?
      .ok_or_else(|| invalid_column(3, Type::Text, "missing activity time"))?,
    journal,
  })
}

/// Applies or reverses each linked input and records its ledger entry.
fn apply_stock(
  tx: &Connection,
  farm: Uuid,
  activity: &Activity,
  at: DateTime<Utc>,
  consume: bool,
) -> Result<(), ActivityError> {
  for input in &activity.journal.inputs {
    let Some(link) = &input.stock else {
      continue;
    };
    let stock =
      inventory::get(tx, farm, link.stock_id).map_err(|error| match error {
        InventoryError::NotFound => ActivityError::InvalidStockLink,
        _ => ActivityError::Inventory(error),
      })?;
    if stock.kind != StockKind::Input
      || stock.name != input.name
      || stock.unit != input.quantity.unit
    {
      return Err(ActivityError::InvalidStockLink);
    }
    let amount = &input.quantity.amount;
    let location = Some(link.location.as_str());
    let (kind, from, to) = if consume {
      inventory::change_balance(tx, stock.id, &link.location, &-amount)?;
      (MovementKind::JournalUse, location, None)
    } else {
      inventory::change_balance(tx, stock.id, &link.location, amount)?;
      (MovementKind::JournalReversal, None, location)
    };
    inventory::record_movement(
      tx,
      stock.id,
      LedgerEntry {
        kind,
        from,
        to,
        quantity: amount,
        at,
        activity: Some(activity.id),
      },
    )?;
  }
  Ok(())
}

/// Preserves SQL failures when resolving the activity's crop cycle.
fn cycle_error(error: CycleError) -> ActivityError {
  match error {
    CycleError::Storage(error) => ActivityError::Storage(error),
    _ => ActivityError::NotFound,
  }
}

/// Lists current farm activities filtered by cycle or indexed input stock.
pub(crate) fn current(
  tx: &Connection,
  farm: Uuid,
  cycle: Option<Uuid>,
  stock: Option<Uuid>,
) -> rusqlite::Result<Vec<Activity>> {
  let sql = format!("{ACTIVITIES}
    AND (?2 IS NULL OR a.cycle_id = ?2)
    AND (?3 IS NULL OR a.id IN (SELECT activity_id FROM activity_stock_links WHERE stock_id = ?3))
    AND NOT EXISTS (SELECT 1 FROM activity_corrections WHERE original_id = a.id)");
  let mut query = tx.prepare(&sql)?;
  let mut activities = query
    .query_map(
      params![
        farm.to_string(),
        cycle.map(|id| id.to_string()),
        stock.map(|id| id.to_string())
      ],
      decode,
    )?
    .collect::<rusqlite::Result<Vec<_>>>()?;
  activities.sort_by_key(|activity| (activity.occurred_at, activity.id));
  Ok(activities)
}
