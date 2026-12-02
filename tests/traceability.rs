//! Forward and reverse traces through activity corrections and harvest dates.

use bigdecimal::BigDecimal;
use chrono::{DateTime, Utc};
use rhizome::{
  Database,
  activity::{
    ActivityInput, InputSource, InputUse, Journal, Quantity, StockLink,
  },
  harvest::{HarvestDetails, UnitOfYield, Yield},
  inventory::{LotAllocation, Receipt, ReceiptOrigin},
  traceability::{ClaimChange, TraceError},
};
use uuid::Uuid;

#[path = "support/planted_farm.rs"]
mod fixture;
use fixture::planted_farm;

#[test]
fn traceability_tracks_stock_both_ways_and_preserves_superseded_claims() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, cycle) =
    planted_farm(&dir.path().join("trace.sqlite"));
  let at = time("2026-01-01T00:00:00Z");
  let stock = receive_seed(&mut db, actor, farm, at);
  let original = db
    .record_activity(actor, farm, event(cycle, at, Some(stock)))
    .unwrap();
  let unlinked = db
    .record_activity(actor, farm, event(cycle, at, None))
    .unwrap();
  let lot = allocate_lot(&mut db, actor, farm, cycle, at);
  let trace = db.trace_lot(actor, farm, lot).unwrap().unwrap();
  assert_eq!(trace.activities, [original.clone(), unlinked.clone()]);
  assert!(trace.has_unlinked_inputs());
  assert!(trace.has_unknown_input_origins());
  assert_eq!(
    db.trace_input(actor, farm, stock).unwrap().unwrap().lots()[0]
      .lot
      .stock
      .id,
    lot
  );
  assert!(db.trace_input(actor, farm, lot).unwrap().is_none());
  assert!(db.trace_lot(actor, farm, stock).unwrap().is_none());
  assert!(matches!(
    db.trace_lot(actor, farm, Uuid::now_v7()),
    Err(TraceError::Inventory(_))
  ));

  let later = time("2026-01-03T00:00:00Z");
  let correction = db
    .correct_activity(
      actor,
      farm,
      original.id,
      "Corrected date",
      Some(event(cycle, later, Some(stock))),
    )
    .unwrap();
  let current = db.trace_lot(actor, farm, lot).unwrap().unwrap();
  assert_eq!(current.activities, [unlinked]);
  assert_eq!(current.prior_claims[0].revision.activity, original);
  assert_eq!(
    current.prior_claims[0].revision.change,
    ClaimChange::Corrected
  );
  assert_eq!(
    current.prior_claims[0].revision.explanation,
    "Corrected date"
  );
  let input = db.trace_input(actor, farm, stock).unwrap().unwrap();
  assert_eq!(
    input.cycles[0].activities[0].id,
    correction.replacement.unwrap()
  );
  assert_eq!(input.lots(), Vec::<&rhizome::traceability::LotTrace>::new());
  assert_eq!(input.prior_lots()[0].lot.stock.id, lot);
  assert_eq!(input.stock.balances[0].quantity, BigDecimal::from(9));
  db.correct_activity(
    actor,
    farm,
    correction.replacement.unwrap(),
    "Retracted",
    None,
  )
  .unwrap();
  let retracted = db.trace_input(actor, farm, stock).unwrap().unwrap();
  assert_eq!(retracted.cycles[0].activities, []);
  assert_eq!(
    retracted.cycles[0].prior_claims[1].change,
    ClaimChange::Deleted
  );
  assert_eq!(retracted.prior_lots().len(), 1);
}

#[allow(clippy::unwrap_used)]
fn time(value: &str) -> DateTime<Utc> {
  value.parse().unwrap()
}

fn event(cycle: Uuid, at: DateTime<Utc>, stock: Option<Uuid>) -> ActivityInput {
  ActivityInput {
    cycle,
    occurred_at: at,
    event: "Sowing".into(),
    journal: Journal {
      inputs: vec![InputUse {
        name: "Seed".into(),
        quantity: Quantity {
          amount: 1.into(),
          unit: "kg".into(),
        },
        method: None,
        cost: None,
        source: InputSource::Purchased,
        stock: stock.map(|stock_id| StockLink {
          stock_id,
          location: "Barn".into(),
        }),
      }],
      ..Journal::default()
    },
  }
}

#[allow(clippy::unwrap_used)]
fn receive_seed(
  db: &mut Database,
  actor: Uuid,
  farm: Uuid,
  at: DateTime<Utc>,
) -> Uuid {
  db.receive_stock(
    actor,
    farm,
    Receipt {
      name: "Seed".into(),
      unit: "kg".into(),
      location: "Barn".into(),
      quantity: 10.into(),
      at,
      origin: ReceiptOrigin {
        supplier: Some("Co-op".into()),
        supplier_batch: None,
      },
    },
  )
  .unwrap()
}

#[allow(clippy::unwrap_used)]
fn allocate_lot(
  db: &mut Database,
  actor: Uuid,
  farm: Uuid,
  cycle: Uuid,
  at: DateTime<Utc>,
) -> Uuid {
  let harvest = db
    .register_harvest(
      actor,
      farm,
      cycle,
      HarvestDetails {
        yield_amount: Yield::new(10.into(), UnitOfYield::Kilograms).unwrap(),
        harvested_at: at,
      },
    )
    .unwrap();
  db.create_lot(
    actor,
    farm,
    harvest.id,
    &LotAllocation {
      name: "A".into(),
      location: "Barn".into(),
      quantity: 5.into(),
      at,
    },
  )
  .unwrap()
}

#[test]
fn input_trace_keeps_cycles_without_allocations() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, cycle) =
    planted_farm(&dir.path().join("trace.sqlite"));
  let at = time("2026-01-01T00:00:00Z");
  let stock = receive_seed(&mut db, actor, farm, at);
  let activity = db
    .record_activity(actor, farm, event(cycle, at, Some(stock)))
    .unwrap();
  let trace = db.trace_input(actor, farm, stock).unwrap().unwrap();
  let impact = &trace.cycles[0];
  assert_eq!(impact.cycle, cycle);
  assert_eq!(impact.activities, [activity]);
  assert_eq!(impact.lots, []);
}
