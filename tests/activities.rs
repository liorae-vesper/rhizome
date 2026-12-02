//! Activity lifecycle and journal stock effects.

use bigdecimal::BigDecimal;
use rhizome::{
  activity::{
    ActivityError, ActivityInput, Disposition, EventType, InputSource,
    InputUse, Journal, JournalError, Labor, Money, Output, Quantity, StockLink,
  },
  inventory::{InventoryError, MovementKind, Receipt, ReceiptOrigin},
};

#[path = "support/planted_farm.rs"]
mod fixture;
use fixture::planted_farm;

#[test]
fn journal_corrections_reverse_stock_and_rollback_failed_replacements() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, cycle) =
    planted_farm(&dir.path().join("journal.sqlite"));
  let at = "2026-01-01T00:00:00Z".parse().unwrap();
  let stock = db
    .receive_stock(
      actor,
      farm,
      Receipt {
        name: "Seed".into(),
        unit: "kg".into(),
        location: "Barn".into(),
        quantity: BigDecimal::from(3),
        at,
        origin: ReceiptOrigin::default(),
      },
    )
    .unwrap();
  let input = |quantity| ActivityInput {
    cycle,
    event: " Fertilization ".into(),
    occurred_at: at,
    journal: Journal {
      inputs: vec![InputUse {
        name: "Seed".into(),
        quantity: Quantity {
          amount: BigDecimal::from(quantity),
          unit: "kg".into(),
        },
        method: None,
        cost: None,
        source: InputSource::Purchased,
        stock: Some(StockLink {
          stock_id: stock,
          location: "Barn".into(),
        }),
      }],
      ..Journal::default()
    },
  };
  let original = db.record_activity(actor, farm, input(2)).unwrap();
  assert_eq!(original.event_type(), EventType::Fertilization);
  assert!(matches!(
    db.correct_activity(actor, farm, original.id, "Too much", Some(input(4))),
    Err(ActivityError::Inventory(InventoryError::InsufficientStock))
  ));
  assert_eq!(
    db.list_activities(actor, farm, cycle).unwrap(),
    std::slice::from_ref(&original)
  );
  assert_eq!(
    db.get_stock(actor, farm, stock).unwrap().balances[0].quantity,
    BigDecimal::from(1)
  );
  let corrected = db
    .correct_activity(actor, farm, original.id, "Fix amount", Some(input(1)))
    .unwrap();
  let replacement = corrected.replacement.unwrap();
  assert_eq!(
    db.list_activities(actor, farm, cycle).unwrap()[0].id,
    replacement
  );
  assert!(matches!(
    db.correct_activity(actor, farm, original.id, "Duplicate", None),
    Err(ActivityError::Conflict)
  ));
  assert_eq!(db.get_activity(actor, farm, original.id).unwrap(), original);
  db.correct_activity(actor, farm, replacement, "Retract", None)
    .unwrap();
  assert_eq!(
    db.activity_corrections(actor, farm, original.id)
      .unwrap()
      .len(),
    2
  );
  assert_eq!(db.list_activities(actor, farm, cycle).unwrap(), []);
  assert_eq!(
    db.get_stock(actor, farm, stock).unwrap().balances[0].quantity,
    BigDecimal::from(3)
  );
  let history = db.stock_history(actor, farm, stock).unwrap();
  assert_eq!(
    history.iter().map(|row| row.kind).collect::<Vec<_>>(),
    [
      MovementKind::Receipt,
      MovementKind::JournalUse,
      MovementKind::JournalReversal,
      MovementKind::JournalUse,
      MovementKind::JournalReversal,
    ]
  );
  assert_eq!(history[2].activity, Some(original.id));
}

#[test]
fn only_in_period_activities_are_stored_and_exact_journal_decimals_survive() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, cycle) =
    planted_farm(&dir.path().join("journal.sqlite"));
  let exact: BigDecimal = "0.12345678901234567890123456789".parse().unwrap();
  let mut input = ActivityInput {
    cycle,
    event: "measure".into(),
    occurred_at: "2025-01-01T00:00:00Z".parse().unwrap(),
    journal: Journal {
      inputs: vec![InputUse {
        name: " Sample ".into(),
        quantity: Quantity {
          amount: exact.clone(),
          unit: "kg".into(),
        },
        method: None,
        cost: None,
        source: InputSource::Unknown,
        stock: None,
      }],
      ..Journal::default()
    },
  };
  assert!(matches!(
    db.record_activity(actor, farm, input.clone()),
    Err(ActivityError::OutsidePeriod)
  ));
  input.occurred_at = "2026-01-01T00:00:00Z".parse().unwrap();
  let activity = db.record_activity(actor, farm, input).unwrap();
  let journal = db.get_activity(actor, farm, activity.id).unwrap().journal;
  assert_eq!(journal.inputs[0].name, "Sample");
  assert_eq!(journal.inputs[0].quantity.amount, exact);
  assert!(
    db.connection()
      .execute(
        "UPDATE activities SET event = 'edited' WHERE id = ?1",
        [activity.id.to_string()]
      )
      .is_err()
  );
}

#[test]
fn journal_validates_labor_output_and_money() {
  let journal = Journal {
    operator: Some(" Alice ".into()),
    labor: vec![Labor {
      worker: " Crew ".into(),
      hours: "1.5".parse().unwrap(),
      cost: Some(Money {
        amount: BigDecimal::from(0),
        currency: " usd ".into(),
      }),
    }],
    outputs: vec![Output {
      name: " Samples ".into(),
      quantity: Quantity {
        amount: BigDecimal::from(2),
        unit: " kg ".into(),
      },
      disposition: Disposition::Stored,
      value: None,
    }],
    ..Journal::default()
  };
  let normalized = journal.clone().validated().unwrap();
  assert_eq!(normalized.operator.as_deref(), Some("Alice"));
  assert_eq!(normalized.labor[0].worker, "Crew");
  assert_eq!(normalized.labor[0].cost.as_ref().unwrap().currency, "USD");
  assert_eq!(normalized.outputs[0].name, "Samples");
  assert_eq!(normalized.outputs[0].quantity.unit, "kg");

  let mut invalid = journal;
  invalid.labor[0].hours = BigDecimal::from(0);
  assert_eq!(
    invalid.validated(),
    Err(JournalError::NonPositive("labor hours"))
  );
}
