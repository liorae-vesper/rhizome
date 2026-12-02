//! Structured journal inputs, labor, and outputs with exact decimals serialized as JSON strings.

use bigdecimal::{BigDecimal, Zero};
use serde::{Deserialize, Serialize};
use uuid::{Uuid, Variant};

use crate::names::trim_name;

/// An exact quantity expressed in a caller-supplied unit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Quantity {
  /// The positive amount recorded.
  pub amount: BigDecimal,
  /// The trimmed unit.
  pub unit: String,
}

/// A nonnegative monetary amount and uppercase currency code.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Money {
  /// The amount in the stated currency.
  pub amount: BigDecimal,
  /// A three-letter currency code.
  pub currency: String,
}

/// How a journal input was obtained.
#[derive(
  Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize,
)]
pub enum InputSource {
  /// Acquired through purchase.
  Purchased,
  /// Produced on the farm.
  FarmProduced,
  /// Acquired through another known source.
  Other,
  /// The source was unrecorded.
  #[default]
  Unknown,
}

/// A stock batch and location supplying a journal input.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StockLink {
  /// The stock batch to consume.
  #[serde(rename = "stockId")]
  pub stock_id: Uuid,
  /// The location from which the input was taken.
  pub location: String,
}

/// An input applied during a crop activity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct InputUse {
  /// The input name, matching stock when linked.
  pub name: String,
  /// The amount used.
  pub quantity: Quantity,
  /// The optional application method.
  pub method: Option<String>,
  /// The optional total input cost.
  pub cost: Option<Money>,
  /// How the input was obtained.
  #[serde(default)]
  pub source: InputSource,
  /// The optional inventory source.
  pub stock: Option<StockLink>,
}

/// Work performed during a crop activity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Labor {
  /// The person or group who performed the work.
  pub worker: String,
  /// Positive hours spent on the work.
  pub hours: BigDecimal,
  /// The optional total labor cost.
  pub cost: Option<Money>,
}

/// What happened to a recorded output.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Disposition {
  /// The output was sold.
  Sold,
  /// The output was stored.
  Stored,
  /// The output was consumed.
  Consumed,
  /// The output had another disposition.
  Other,
}

/// An output produced during a crop activity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Output {
  /// The output name.
  pub name: String,
  /// The amount produced.
  pub quantity: Quantity,
  /// The subsequent disposition.
  pub disposition: Disposition,
  /// The optional output value.
  pub value: Option<Money>,
}

/// Structured field notes attached to a recorded crop activity.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Journal {
  /// The optional operator description.
  pub operator: Option<String>,
  /// Optional notes.
  pub notes: Option<String>,
  /// Inputs in the order supplied.
  pub inputs: Vec<InputUse>,
  /// Labor entries in the order supplied.
  pub labor: Vec<Labor>,
  /// Outputs in the order supplied.
  pub outputs: Vec<Output>,
}

/// A journal field failed validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum JournalError {
  /// A supplied text field is blank.
  #[error("{0} cannot be blank")]
  Blank(&'static str),
  /// A quantity or labor duration is nonpositive.
  #[error("{0} must be positive")]
  NonPositive(&'static str),
  /// A money amount is negative.
  #[error("money amount cannot be negative")]
  NegativeMoney,
  /// The currency is not a three-letter ASCII code.
  #[error("currency must be a three-letter ASCII code")]
  InvalidCurrency,
  /// The stock identifier is invalid.
  #[error("journal stock identifier must be a UUIDv7")]
  InvalidStockId,
}

impl Journal {
  /// Trims and validates every supplied journal field.
  ///
  /// # Errors
  ///
  /// Returns the first invalid description, quantity, currency, or stock link.
  pub fn validated(mut self) -> Result<Self, JournalError> {
    optional_text(&mut self.operator, "operator")?;
    optional_text(&mut self.notes, "notes")?;
    for input in &mut self.inputs {
      normalize_text(&mut input.name, "input name")?;
      input.quantity.validate()?;
      optional_text(&mut input.method, "application method")?;
      validate_money(&mut input.cost)?;
      if let Some(link) = &mut input.stock {
        if link.stock_id.get_version_num() != 7
          || link.stock_id.get_variant() != Variant::RFC4122
        {
          return Err(JournalError::InvalidStockId);
        }
        normalize_text(&mut link.location, "stock location")?;
      }
    }
    for labor in &mut self.labor {
      normalize_text(&mut labor.worker, "worker")?;
      require_positive(&labor.hours, "labor hours")?;
      validate_money(&mut labor.cost)?;
    }
    for output in &mut self.outputs {
      normalize_text(&mut output.name, "output name")?;
      output.quantity.validate()?;
      validate_money(&mut output.value)?;
    }
    Ok(self)
  }
}

impl Quantity {
  /// Checks the amount and normalizes its unit.
  fn validate(&mut self) -> Result<(), JournalError> {
    require_positive(&self.amount, "quantity")?;
    normalize_text(&mut self.unit, "unit")
  }
}

/// Trims a supplied field and rejects an empty result.
fn normalize_text(
  value: &mut String,
  label: &'static str,
) -> Result<(), JournalError> {
  let normalized = trim_name(value);
  if normalized.is_empty() {
    return Err(JournalError::Blank(label));
  }
  if normalized.len() != value.len() {
    *value = normalized.to_owned();
  }
  Ok(())
}

/// Applies text normalization only when a field was supplied.
fn optional_text(
  value: &mut Option<String>,
  label: &'static str,
) -> Result<(), JournalError> {
  if let Some(value) = value {
    normalize_text(value, label)?;
  }
  Ok(())
}

/// Rejects nonpositive quantities and durations.
fn require_positive(
  value: &BigDecimal,
  label: &'static str,
) -> Result<(), JournalError> {
  if value <= &BigDecimal::zero() {
    Err(JournalError::NonPositive(label))
  } else {
    Ok(())
  }
}

/// Validates optional money and canonicalizes its currency code.
fn validate_money(money: &mut Option<Money>) -> Result<(), JournalError> {
  if let Some(money) = money {
    if money.amount < BigDecimal::zero() {
      return Err(JournalError::NegativeMoney);
    }
    let currency = trim_name(&money.currency).to_uppercase();
    if currency.len() != 3
      || !currency.bytes().all(|byte| byte.is_ascii_alphabetic())
    {
      return Err(JournalError::InvalidCurrency);
    }
    money.currency = currency;
  }
  Ok(())
}
