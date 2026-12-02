//! Farm task planning, assignment, and journal-backed completion.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, Permission},
  activity::{self, ActivityError, ActivityInput},
  cycle::{self, CycleError},
  names::trim_name,
  plot::{self, PlotError},
  storage::{
    invalid_column, read_optional_uuid, read_timestamp, read_uuid_v7,
    timestamp_text,
  },
};

/// The current lifecycle state of a farm task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskStatus {
  /// The task has been planned.
  Planned,
  /// Work has begun.
  InProgress,
  /// Work has been completed.
  Completed,
  /// The task was cancelled.
  Cancelled,
}

impl TaskStatus {
  /// Returns the status label stored in SQLite.
  fn label(self) -> &'static str {
    match self {
      Self::Planned => "Planned",
      Self::InProgress => "InProgress",
      Self::Completed => "Completed",
      Self::Cancelled => "Cancelled",
    }
  }

  /// Indicates whether edits and lifecycle transitions are permitted.
  fn is_open(self) -> bool {
    matches!(self, Self::Planned | Self::InProgress)
  }

  /// Decodes a status label written by the task store.
  fn parse(raw: &str) -> Option<Self> {
    [
      Self::Planned,
      Self::InProgress,
      Self::Completed,
      Self::Cancelled,
    ]
    .into_iter()
    .find(|status| status.label() == raw)
  }
}

/// The editable title, deadline, assignee, and production links of a farm task.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TaskDetails {
  /// A nonblank task description.
  pub title: String,
  /// The optional due time.
  pub due_at: Option<DateTime<Utc>>,
  /// The assigned farm member, if any.
  pub assignee: Option<Uuid>,
  /// The plot explicitly linked to the task, if any.
  pub plot: Option<Uuid>,
  /// The crop cycle explicitly linked to the task, if any.
  pub cycle: Option<Uuid>,
}

/// A persisted task snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Task {
  /// The task identifier.
  pub id: Uuid,
  /// The farm where the task is planned.
  pub farm: Uuid,
  /// The editable task values.
  pub details: TaskDetails,
  /// The task's current lifecycle state.
  pub status: TaskStatus,
  /// The activity recorded on completion, if any.
  pub activity: Option<Uuid>,
}

/// A task action failure.
#[derive(Debug, thiserror::Error)]
pub enum TaskError {
  /// The requested record is missing, deleted, or outside the farm.
  #[error("task or linked record not found")]
  NotFound,
  /// The title is blank after trimming.
  #[error("task title cannot be blank")]
  BlankTitle,
  /// The assignee, plot, or cycle does not match the farm or supplied links.
  #[error("task references an invalid assignee, plot, or cycle")]
  InvalidReference,
  /// The stored task differs from the expected snapshot.
  #[error("task snapshot is stale")]
  Conflict,
  /// The task has reached a terminal state.
  #[error("completed and cancelled tasks cannot be edited")]
  CannotEdit,
  /// The requested lifecycle transition is unavailable.
  #[error("invalid task status transition")]
  InvalidTransition,
  /// The optional completion activity references a different cycle.
  #[error("completion activity must belong to the task's cycle")]
  ActivityCycleMismatch,
  /// Recording an activity prevented task completion.
  #[error(transparent)]
  Activity(#[from] ActivityError),
  /// Farm authorization failed.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// SQLite failed or returned invalid data.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

/// Selects live tasks from a single farm.
const TASKS: &str = "SELECT id, farm_id, title, due_at, assignee, plot_id, cycle_id, status, activity_id
FROM tasks WHERE farm_id = ?1 AND deleted = 0";

impl Database {
  /// Creates a planned task after validating its farm references.
  ///
  /// # Errors
  ///
  /// Returns an error for invalid details or failed authorization or storage.
  pub fn create_task(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    mut details: TaskDetails,
  ) -> Result<Task, TaskError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      validate(tx, farm, &mut details)?;
      let id = Uuid::now_v7();
      tx.execute(
        "INSERT INTO tasks (id, farm_id, title, due_at, assignee, plot_id, cycle_id, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'Planned')",
        params![id.to_string(), farm.to_string(), details.title, details.due_at.map(timestamp_text),
          details.assignee.map(|id| id.to_string()), details.plot.map(|id| id.to_string()), details.cycle.map(|id| id.to_string())],
      )?;
      Ok(Task { id, farm, details, status: TaskStatus::Planned, activity: None })
    })
  }

  /// Reads a non-deleted task in the authorized farm.
  ///
  /// # Errors
  ///
  /// Returns an error if the task is missing or authorization or storage fails.
  pub fn get_task(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Task, TaskError> {
    self.authorized(actor, farm, Permission::Read, |tx| get(tx, farm, id))
  }

  /// Lists non-deleted farm tasks in identifier order.
  ///
  /// # Errors
  ///
  /// Returns an error if authorization or storage fails.
  pub fn list_tasks(
    &mut self,
    actor: Uuid,
    farm: Uuid,
  ) -> Result<Vec<Task>, TaskError> {
    self.authorized(actor, farm, Permission::Read, |tx| list(tx, farm, "", []))
  }

  /// Lists open tasks due before the supplied instant in deadline and identifier order.
  ///
  /// # Errors
  ///
  /// Returns an error if authorization or storage fails.
  pub fn overdue_tasks(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    as_of: DateTime<Utc>,
  ) -> Result<Vec<Task>, TaskError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      let mut tasks = list(
        tx,
        farm,
        "AND status IN ('Planned', 'InProgress') AND due_at IS NOT NULL",
        [],
      )?;
      tasks.retain(|task| task.details.due_at.is_some_and(|due| due < as_of));
      tasks.sort_by_key(|task| (task.details.due_at, task.id));
      Ok(tasks)
    })
  }

  /// Lists all non-deleted tasks assigned to the given user.
  ///
  /// # Errors
  ///
  /// Returns an error if authorization or storage fails.
  pub fn tasks_assigned_to(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    user: Uuid,
  ) -> Result<Vec<Task>, TaskError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      list(tx, farm, "AND assignee = ?2", [user.to_string()])
    })
  }

  /// Lists tasks directly linked to a live plot in the farm.
  ///
  /// # Errors
  ///
  /// Returns an error if the plot is absent or authorization or storage fails.
  pub fn tasks_by_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Vec<Task>, TaskError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      plot::get(tx, farm, id).map_err(plot_error)?;
      list(tx, farm, "AND plot_id = ?2", [id.to_string()])
    })
  }

  /// Lists tasks directly linked to a live cycle in the farm.
  ///
  /// # Errors
  ///
  /// Returns an error if the cycle is absent or authorization or storage fails.
  pub fn tasks_by_cycle(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Vec<Task>, TaskError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      cycle::get(tx, farm, id).map_err(cycle_error)?;
      list(tx, farm, "AND cycle_id = ?2", [id.to_string()])
    })
  }

  /// Replaces the details of an open task against its expected snapshot.
  ///
  /// # Errors
  ///
  /// Returns an error for stale snapshots, invalid details, or failed authorization or storage.
  pub fn edit_task(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    expected: &Task,
    mut details: TaskDetails,
  ) -> Result<(), TaskError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let current = get(tx, farm, expected.id)?;
      if &current != expected { return Err(TaskError::Conflict); }
      if !current.status.is_open() { return Err(TaskError::CannotEdit); }
      validate(tx, farm, &mut details)?;
      tx.execute(
        "UPDATE tasks SET title = ?2, due_at = ?3, assignee = ?4, plot_id = ?5, cycle_id = ?6 WHERE id = ?1",
        params![current.id.to_string(), details.title, details.due_at.map(timestamp_text), details.assignee.map(|id| id.to_string()),
          details.plot.map(|id| id.to_string()), details.cycle.map(|id| id.to_string())],
      )?;
      Ok(())
    })
  }

  /// Changes an open task to planned, in progress, or cancelled.
  ///
  /// # Errors
  ///
  /// Returns an error for unavailable transitions or failed authorization or storage.
  pub fn set_task_status(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
    status: TaskStatus,
  ) -> Result<(), TaskError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      if !get(tx, farm, id)?.status.is_open() || status == TaskStatus::Completed
      {
        return Err(TaskError::InvalidTransition);
      }
      tx.execute(
        "UPDATE tasks SET status = ?2 WHERE id = ?1",
        params![id.to_string(), status.label()],
      )?;
      Ok(())
    })
  }

  /// Completes an open task and returns the ID of its optional journal activity.
  ///
  /// # Errors
  ///
  /// Returns an error for unavailable transitions, invalid activities, or failed authorization or storage.
  pub fn complete_task(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
    record: Option<ActivityInput>,
  ) -> Result<Option<Uuid>, TaskError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let task = get(tx, farm, id)?;
      if !task.status.is_open() {
        return Err(TaskError::InvalidTransition);
      }
      let activity = if let Some(input) = record {
        if task.details.cycle != Some(input.cycle) {
          return Err(TaskError::ActivityCycleMismatch);
        }
        Some(activity::record(tx, farm, input)?.id)
      } else {
        None
      };
      tx.execute(
        "UPDATE tasks SET status = 'Completed', activity_id = ?2 WHERE id = ?1",
        params![id.to_string(), activity.map(|id| id.to_string())],
      )?;
      Ok(activity)
    })
  }

  /// Soft-deletes a farm task while preserving any activity recorded on completion.
  ///
  /// # Errors
  ///
  /// Returns an error if the task is absent or authorization or storage fails.
  pub fn delete_task(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<(), TaskError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let affected = tx.execute("UPDATE tasks SET deleted = 1 WHERE farm_id = ?1 AND id = ?2 AND deleted = 0",
        params![farm.to_string(), id.to_string()])?;
      if affected == 0 { return Err(TaskError::NotFound); }
      Ok(())
    })
  }
}

/// Loads a task while checking that it belongs to the selected farm.
fn get(tx: &Connection, farm: Uuid, id: Uuid) -> Result<Task, TaskError> {
  tx.query_row(
    &format!("{TASKS} AND id = ?2"),
    params![farm.to_string(), id.to_string()],
    decode,
  )
  .optional()?
  .ok_or(TaskError::NotFound)
}

/// Reads farm tasks matching a fixed SQL suffix and bound parameters.
fn list<const N: usize>(
  tx: &Connection,
  farm: Uuid,
  filter: &str,
  values: [String; N],
) -> Result<Vec<Task>, TaskError> {
  let mut query = tx.prepare(&format!("{TASKS} {filter} ORDER BY id"))?;
  let parameters = std::iter::once(farm.to_string()).chain(values);
  Ok(
    query
      .query_map(rusqlite::params_from_iter(parameters), decode)?
      .collect::<rusqlite::Result<_>>()?,
  )
}

/// Trims the title and checks membership, plot, and cycle references in the write transaction.
fn validate(
  tx: &Connection,
  farm: Uuid,
  details: &mut TaskDetails,
) -> Result<(), TaskError> {
  let title = trim_name(&details.title);
  if title.is_empty() {
    return Err(TaskError::BlankTitle);
  }
  details.title = title.to_owned();
  if let Some(assignee) = details.assignee
    && !tx
      .prepare(
        "SELECT 1 FROM farm_memberships WHERE farm_id = ?1 AND user_id = ?2",
      )?
      .exists(params![farm.to_string(), assignee.to_string()])?
  {
    return Err(TaskError::InvalidReference);
  }
  if let Some(id) = details.plot {
    plot::get(tx, farm, id)
      .map_err(plot_error)
      .map_err(reference_error)?;
  }
  if let Some(id) = details.cycle {
    let cycle = cycle::get(tx, farm, id)
      .map_err(cycle_error)
      .map_err(reference_error)?;
    if details.plot.is_some_and(|plot| plot != cycle.plot) {
      return Err(TaskError::InvalidReference);
    }
  }
  Ok(())
}

/// Decodes a task row and validates its persistent identifiers and title.
fn decode(row: &Row<'_>) -> rusqlite::Result<Task> {
  let title = row.get::<_, String>(2)?;
  let title = trim_name(&title);
  if title.is_empty() {
    return Err(invalid_column(2, Type::Text, "blank stored task title"));
  }
  let status = TaskStatus::parse(&row.get::<_, String>(7)?)
    .ok_or_else(|| invalid_column(7, Type::Text, "invalid task status"))?;
  Ok(Task {
    id: read_uuid_v7(row, 0)?,
    farm: read_uuid_v7(row, 1)?,
    details: TaskDetails {
      title: title.to_owned(),
      due_at: read_timestamp(row, 3)?,
      assignee: read_optional_uuid(row, 4)?,
      plot: read_optional_uuid(row, 5)?,
      cycle: read_optional_uuid(row, 6)?,
    },
    status,
    activity: read_optional_uuid(row, 8)?,
  })
}

/// Preserves SQL failures when resolving a task's plot reference.
fn plot_error(error: PlotError) -> TaskError {
  match error {
    PlotError::Storage(error) => TaskError::Storage(error),
    _ => TaskError::NotFound,
  }
}

/// Preserves SQL failures when resolving a task's crop cycle reference.
fn cycle_error(error: CycleError) -> TaskError {
  match error {
    CycleError::Storage(error) => TaskError::Storage(error),
    _ => TaskError::NotFound,
  }
}

/// Reports a missing reference as invalid during task creation or edits.
fn reference_error(error: TaskError) -> TaskError {
  match error {
    TaskError::NotFound => TaskError::InvalidReference,
    _ => error,
  }
}
