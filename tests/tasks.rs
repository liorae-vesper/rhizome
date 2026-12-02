//! Task planning, authorization, and atomic completion.

use rhizome::{
  activity::{ActivityError, ActivityInput, Journal},
  task::{TaskDetails, TaskError, TaskStatus},
};
use uuid::Uuid;

#[path = "support/planted_farm.rs"]
mod fixture;
use fixture::planted_farm;

#[test]
fn plans_filters_and_edits_tasks_with_farm_references() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, cycle) =
    planted_farm(&dir.path().join("tasks.sqlite"));
  let plot = db.get_cycle(actor, farm, cycle).unwrap().plot;
  let due = "2026-01-02T00:00:00Z".parse().unwrap();
  let details = TaskDetails {
    title: " Weed ".into(),
    due_at: Some(due),
    assignee: Some(actor),
    plot: Some(plot),
    cycle: Some(cycle),
  };
  let foreign = TaskDetails {
    assignee: Some(Uuid::now_v7()),
    ..details.clone()
  };
  assert!(matches!(
    db.create_task(actor, farm, foreign),
    Err(TaskError::InvalidReference)
  ));
  let task = db.create_task(actor, farm, details.clone()).unwrap();
  assert_eq!(task.details.title, "Weed");
  assert_eq!(task.status, TaskStatus::Planned);
  assert_eq!(db.overdue_tasks(actor, farm, due).unwrap(), []);
  assert_eq!(
    db.tasks_assigned_to(actor, farm, actor).unwrap(),
    std::slice::from_ref(&task)
  );
  assert_eq!(
    db.tasks_by_plot(actor, farm, plot).unwrap(),
    std::slice::from_ref(&task)
  );
  assert_eq!(
    db.tasks_by_cycle(actor, farm, cycle).unwrap(),
    std::slice::from_ref(&task)
  );
  db.set_task_status(actor, farm, task.id, TaskStatus::InProgress)
    .unwrap();
  assert!(matches!(
    db.edit_task(actor, farm, &task, details.clone()),
    Err(TaskError::Conflict)
  ));
  let started = db.get_task(actor, farm, task.id).unwrap();
  db.edit_task(
    actor,
    farm,
    &started,
    TaskDetails {
      title: "Water".into(),
      ..details
    },
  )
  .unwrap();
  let overdue = db
    .overdue_tasks(actor, farm, "2026-01-03T00:00:00Z".parse().unwrap())
    .unwrap();
  assert_eq!(overdue[0].details.title, "Water");
}

#[test]
fn completion_is_atomic_and_preserves_activity_after_task_deletion() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, cycle) =
    planted_farm(&dir.path().join("tasks.sqlite"));
  let task = db
    .create_task(
      actor,
      farm,
      TaskDetails {
        title: "Weed".into(),
        cycle: Some(cycle),
        ..TaskDetails::default()
      },
    )
    .unwrap();
  assert!(matches!(
    db.set_task_status(actor, farm, task.id, TaskStatus::Completed),
    Err(TaskError::InvalidTransition)
  ));
  let mut record = ActivityInput {
    cycle,
    event: "Weeding".into(),
    occurred_at: "2025-01-01T00:00:00Z".parse().unwrap(),
    journal: Journal::default(),
  };
  assert!(matches!(
    db.complete_task(actor, farm, task.id, Some(record.clone())),
    Err(TaskError::Activity(ActivityError::OutsidePeriod))
  ));
  assert_eq!(db.get_task(actor, farm, task.id).unwrap(), task);
  assert_eq!(db.list_activities(actor, farm, cycle).unwrap(), []);
  record.occurred_at = "2026-01-02T00:00:00Z".parse().unwrap();
  let id = db
    .complete_task(actor, farm, task.id, Some(record))
    .unwrap()
    .unwrap();
  let completed = db.get_task(actor, farm, task.id).unwrap();
  assert_eq!(completed.status, TaskStatus::Completed);
  assert_eq!(completed.activity, Some(id));
  assert!(matches!(
    db.complete_task(actor, farm, task.id, None),
    Err(TaskError::InvalidTransition)
  ));
  db.delete_task(actor, farm, task.id).unwrap();
  assert!(matches!(
    db.get_task(actor, farm, task.id),
    Err(TaskError::NotFound)
  ));
  assert_eq!(db.get_activity(actor, farm, id).unwrap().event, "Weeding");
}

#[test]
fn failed_task_update_rolls_back_activity_and_stock_consumption() {
  use bigdecimal::BigDecimal;
  use rhizome::{
    activity::{InputSource, InputUse, Quantity, StockLink},
    inventory::{Receipt, ReceiptOrigin},
  };

  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, cycle) =
    planted_farm(&dir.path().join("tasks.sqlite"));
  let at = "2026-01-02T00:00:00Z".parse().unwrap();
  let stock = db
    .receive_stock(
      actor,
      farm,
      Receipt {
        name: "Seed".into(),
        unit: "kg".into(),
        location: "Barn".into(),
        quantity: BigDecimal::from(2),
        at,
        origin: ReceiptOrigin::default(),
      },
    )
    .unwrap();
  let task = db
    .create_task(
      actor,
      farm,
      TaskDetails {
        title: "Sow".into(),
        cycle: Some(cycle),
        ..TaskDetails::default()
      },
    )
    .unwrap();
  db.connection().execute_batch(
    "CREATE TRIGGER reject_completion BEFORE UPDATE OF status ON tasks
     WHEN NEW.status = 'Completed' BEGIN SELECT RAISE(ABORT, 'completion rejected'); END;",
  ).unwrap();
  let journal = Journal {
    inputs: vec![InputUse {
      name: "Seed".into(),
      quantity: Quantity {
        amount: BigDecimal::from(1),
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
  };
  let input = ActivityInput {
    cycle,
    event: "Sowing".into(),
    occurred_at: at,
    journal,
  };
  assert!(matches!(
    db.complete_task(actor, farm, task.id, Some(input)),
    Err(TaskError::Storage(_))
  ));
  assert_eq!(db.get_task(actor, farm, task.id).unwrap(), task);
  assert_eq!(db.list_activities(actor, farm, cycle).unwrap(), []);
  assert_eq!(
    db.get_stock(actor, farm, stock).unwrap().balances[0].quantity,
    BigDecimal::from(2)
  );
  assert_eq!(db.stock_history(actor, farm, stock).unwrap().len(), 1);
}
