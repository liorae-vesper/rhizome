//! Forward lot traces and reverse input traces through the crop journal.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, params, types::Type};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, Permission},
  activity::{self, Activity, InputUse},
  harvest::{self, HarvestError},
  inventory::{self, HarvestLot, InventoryError, Stock, StockKind},
  storage::{invalid_column, read_timestamp},
};

/// An activity input and its inventory batch when linked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TracedInput {
  /// The activity that recorded the input.
  pub activity: Activity,
  /// The recorded input details.
  pub input: InputUse,
  /// The current view of the linked stock batch.
  pub stock: Option<Stock>,
}

/// How a historical activity claim was superseded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimChange {
  /// A replacement activity superseded the claim.
  Corrected,
  /// The claim was retracted without a replacement.
  Deleted,
}

/// A superseded activity claim and the correction that recorded the change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimRevision {
  /// The original activity snapshot.
  pub activity: Activity,
  /// Whether the activity was replaced or retracted.
  pub change: ClaimChange,
  /// The correction's insertion sequence.
  pub sequence: i64,
  /// The time the correction was made.
  pub changed_at: DateTime<Utc>,
  /// The identity that recorded the correction.
  pub actor: String,
  /// The recorded explanation for the correction.
  pub explanation: String,
}

/// A historical claim and the stock inputs it recorded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PriorClaim {
  /// The superseded activity and correction metadata.
  pub revision: ClaimRevision,
  /// The inputs listed in the historical activity.
  pub inputs: Vec<TracedInput>,
}

/// The crop activities and inputs associated with a harvest lot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LotTrace {
  /// The harvest lot and its current stock view.
  pub lot: HarvestLot,
  /// The harvest time used as the inclusive trace cutoff.
  pub harvested_at: DateTime<Utc>,
  /// Current activities that occurred by the harvest time.
  pub activities: Vec<Activity>,
  /// Inputs recorded by the current activities.
  pub inputs: Vec<TracedInput>,
  /// Superseded claims that occurred by the harvest time.
  pub prior_claims: Vec<PriorClaim>,
}

impl LotTrace {
  /// Checks whether a current input lacks a stock reference.
  pub fn has_unlinked_inputs(&self) -> bool {
    self.inputs.iter().any(|input| input.stock.is_none())
  }

  /// Checks whether a linked current input lacks its supplier or batch reference.
  pub fn has_unknown_input_origins(&self) -> bool {
    self.inputs.iter().any(|input| {
      input.stock.as_ref().is_some_and(|stock| {
        stock.origin.supplier.is_none() || stock.origin.supplier_batch.is_none()
      })
    })
  }
}

/// How an input batch affected one crop cycle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CycleImpact {
  /// The affected crop cycle.
  pub cycle: Uuid,
  /// Current activities that used the batch.
  pub activities: Vec<Activity>,
  /// Lots reached through current activities.
  pub lots: Vec<LotTrace>,
  /// Historical claims that used the batch.
  pub prior_claims: Vec<ClaimRevision>,
  /// Lots reached through historical claims.
  pub prior_lots: Vec<LotTrace>,
}

/// Current and historical impact of an input batch across crop cycles.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InputTrace {
  /// The input batch and its current balances.
  pub stock: Stock,
  /// Affected cycles in identifier order, including cycles with no lots.
  pub cycles: Vec<CycleImpact>,
}

impl InputTrace {
  /// Collects lots reached through current activities in cycle and lot order.
  pub fn lots(&self) -> Vec<&LotTrace> {
    self.cycles.iter().flat_map(|impact| &impact.lots).collect()
  }

  /// Collects lots reached through historical claims in cycle and lot order.
  pub fn prior_lots(&self) -> Vec<&LotTrace> {
    self
      .cycles
      .iter()
      .flat_map(|impact| &impact.prior_lots)
      .collect()
  }
}

/// A traceability lookup failure.
#[derive(Debug, thiserror::Error)]
pub enum TraceError {
  /// Farm authorization failed.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// Stock is missing, outside the farm, or invalid.
  #[error(transparent)]
  Inventory(#[from] InventoryError),
  /// The source harvest could not be loaded.
  #[error(transparent)]
  Harvest(#[from] HarvestError),
  /// SQLite failed or returned invalid trace data.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

impl Database {
  /// Traces a lot to the current and superseded crop claims preceding its harvest.
  ///
  /// # Errors
  ///
  /// Returns an error when stock is absent or authorization or storage fails.
  pub fn trace_lot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Option<LotTrace>, TraceError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      let stock = inventory::get(tx, farm, id)?;
      inventory::read_lot(tx, stock)?
        .map(|lot| {
          let harvested_at =
            harvest::get(tx, farm, lot.harvest)?.details.harvested_at;
          lot_trace(tx, farm, lot, harvested_at)
        })
        .transpose()
    })
  }

  /// Traces an input batch to affected crop cycles and lots.
  ///
  /// # Errors
  ///
  /// Returns an error when stock is absent or authorization or storage fails.
  pub fn trace_input(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Option<InputTrace>, TraceError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      let stock = inventory::get(tx, farm, id)?;
      if stock.kind != StockKind::Input {
        return Ok(None);
      }
      let mut cycles = BTreeMap::<Uuid, CycleImpact>::new();
      for activity in activity::current(tx, farm, None, Some(id))?
        .into_iter()
        .filter(|record| uses_stock(record, id))
      {
        impact(&mut cycles, activity.cycle)
          .activities
          .push(activity);
      }
      for revision in revisions(tx, farm, None, Some(id))?
        .into_iter()
        .filter(|claim| uses_stock(&claim.activity, id))
      {
        impact(&mut cycles, revision.activity.cycle)
          .prior_claims
          .push(revision);
      }
      for cycle in cycles.values_mut() {
        load_affected_lots(tx, farm, cycle)?;
      }
      Ok(Some(InputTrace {
        stock,
        cycles: cycles.into_values().collect(),
      }))
    })
  }
}

/// Returns the impact accumulator for a cycle referenced by the input.
fn impact(
  cycles: &mut BTreeMap<Uuid, CycleImpact>,
  cycle: Uuid,
) -> &mut CycleImpact {
  cycles.entry(cycle).or_insert_with(|| CycleImpact {
    cycle,
    activities: Vec::new(),
    lots: Vec::new(),
    prior_claims: Vec::new(),
    prior_lots: Vec::new(),
  })
}

/// Checks whether any input in an activity refers to a stock batch.
fn uses_stock(activity: &Activity, stock: Uuid) -> bool {
  activity.journal.inputs.iter().any(|input| {
    input
      .stock
      .as_ref()
      .is_some_and(|link| link.stock_id == stock)
  })
}

/// Builds an individual lot trace using the source harvest as its time cutoff.
fn lot_trace(
  tx: &Connection,
  farm: Uuid,
  lot: HarvestLot,
  harvested_at: DateTime<Utc>,
) -> Result<LotTrace, TraceError> {
  let activities = activity::current(tx, farm, Some(lot.cycle), None)?
    .into_iter()
    .filter(|activity| activity.occurred_at <= harvested_at)
    .collect::<Vec<_>>();
  let inputs = trace_inputs(tx, farm, &activities)?;
  let mut prior_claims = Vec::new();
  for revision in revisions(tx, farm, Some(lot.cycle), None)?
    .into_iter()
    .filter(|claim| claim.activity.occurred_at <= harvested_at)
  {
    let inputs =
      trace_inputs(tx, farm, std::slice::from_ref(&revision.activity))?;
    prior_claims.push(PriorClaim { revision, inputs });
  }
  Ok(LotTrace {
    lot,
    harvested_at,
    activities,
    inputs,
    prior_claims,
  })
}

/// Resolves the current inventory snapshot for each linked journal input.
fn trace_inputs(
  tx: &Connection,
  farm: Uuid,
  activities: &[Activity],
) -> Result<Vec<TracedInput>, TraceError> {
  let mut inputs = Vec::new();
  for activity in activities {
    for input in &activity.journal.inputs {
      let stock = input
        .stock
        .as_ref()
        .map(|link| inventory::get(tx, farm, link.stock_id))
        .transpose()?;
      inputs.push(TracedInput {
        activity: activity.clone(),
        input: input.clone(),
        stock,
      });
    }
  }
  Ok(inputs)
}

/// Loads replacement and retraction claims using stored correction order.
fn revisions(
  tx: &Connection,
  farm: Uuid,
  cycle: Option<Uuid>,
  stock: Option<Uuid>,
) -> rusqlite::Result<Vec<ClaimRevision>> {
  let mut query = tx.prepare(
    "SELECT a.id, a.cycle_id, a.event, a.occurred_at, a.journal,
      r.rowid, r.actor, r.recorded_at, r.reason, r.replacement_id IS NOT NULL
     FROM activity_corrections r JOIN activities a ON a.id = r.original_id
     JOIN cycles c ON c.id = a.cycle_id JOIN plots p ON p.id = c.plot_id
     WHERE p.farm_id = ?1 AND p.deleted = 0 AND c.deleted = 0 AND a.deleted = 0
       AND (?2 IS NULL OR c.id = ?2)
       AND (?3 IS NULL OR a.id IN (SELECT activity_id FROM activity_stock_links WHERE stock_id = ?3))
     ORDER BY r.rowid",
  )?;
  query
    .query_map(
      params![
        farm.to_string(),
        cycle.map(|id| id.to_string()),
        stock.map(|id| id.to_string())
      ],
      |row| {
        Ok(ClaimRevision {
          activity: activity::decode(row)?,
          change: if row.get(9)? {
            ClaimChange::Corrected
          } else {
            ClaimChange::Deleted
          },
          sequence: row.get(5)?,
          changed_at: read_timestamp(row, 7)?.ok_or_else(|| {
            invalid_column(7, Type::Text, "missing correction time")
          })?,
          actor: row.get(6)?,
          explanation: row.get(8)?,
        })
      },
    )?
    .collect()
}

/// Associates lots with current and historical claims at or before their harvest.
fn load_affected_lots(
  tx: &Connection,
  farm: Uuid,
  cycle: &mut CycleImpact,
) -> Result<(), TraceError> {
  let current = cycle
    .activities
    .iter()
    .map(|activity| activity.occurred_at)
    .min();
  let prior = cycle
    .prior_claims
    .iter()
    .map(|claim| claim.activity.occurred_at)
    .min();
  for lot in inventory::lots_for_cycle(tx, farm, cycle.cycle)? {
    let harvested_at =
      harvest::get(tx, farm, lot.harvest)?.details.harvested_at;
    let reaches_current = current.is_some_and(|at| at <= harvested_at);
    let reaches_prior = prior.is_some_and(|at| at <= harvested_at);
    if !reaches_current && !reaches_prior {
      continue;
    }
    let trace = lot_trace(tx, farm, lot, harvested_at)?;
    match (reaches_current, reaches_prior) {
      (true, true) => {
        cycle.lots.push(trace.clone());
        cycle.prior_lots.push(trace);
      }
      (true, false) => cycle.lots.push(trace),
      (false, true) => cycle.prior_lots.push(trace),
      (false, false) => {}
    }
  }
  Ok(())
}
