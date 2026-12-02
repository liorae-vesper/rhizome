//! Validated `GeoJSON` geometry and planar topology.
//!
//! # Examples
//!
//! ```
//! use rhizome::geometry::Geometry;
//!
//! let plot: Geometry = serde_json::from_str(r#"{
//!     "type": "Polygon",
//!     "coordinates": [[[0,0],[4,0],[4,4],[0,4],[0,0]]]
//! }"#)?;
//! let interior: Geometry = serde_json::from_str(
//!     r#"{"type":"Point","coordinates":[2,2,120]}"#,
//! )?;
//! let boundary: Geometry = serde_json::from_str(
//!     r#"{"type":"Point","coordinates":[0,2]}"#,
//! )?;
//!
//! assert!(plot.is_valid());
//! assert!(plot.contains(&interior));
//! assert!(plot.intersects(&boundary));
//! assert!(plot.is_neighbor(&boundary));
//! assert!(!plot.contains(&boundary));
//! # Ok::<(), serde_json::Error>(())
//! ```

mod topology;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// A `GeoJSON` coordinate array with longitude and latitude in degrees and optional altitude in meters.
///
/// ```compile_fail
/// use rhizome::geometry::Position;
/// let invalid = Position { longitude: 0.0, latitude: 0.0, altitude: Some(f64::NAN) };
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
  /// Longitude in decimal degrees within ±180°.
  longitude: f64,
  /// Latitude in decimal degrees within ±90°.
  latitude: f64,
  /// Optional finite altitude in meters.
  altitude: Option<f64>,
}

impl Position {
  /// Creates a position if longitude is in ±180°, latitude is in ±90°, and altitude is finite.
  pub fn new(
    longitude: f64,
    latitude: f64,
    altitude: Option<f64>,
  ) -> Option<Self> {
    ((-180.0..=180.0).contains(&longitude)
      && (-90.0..=90.0).contains(&latitude)
      && altitude.is_none_or(f64::is_finite))
    .then_some(Self {
      longitude,
      latitude,
      altitude,
    })
  }

  /// Returns longitude and latitude in degrees, followed by optional altitude in meters.
  pub fn ordinates(self) -> (f64, f64, Option<f64>) {
    (self.longitude, self.latitude, self.altitude)
  }
}

impl Serialize for Position {
  /// Serializes a position as longitude, latitude, and altitude when present.
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    match self.altitude {
      Some(altitude) => {
        [self.longitude, self.latitude, altitude].serialize(serializer)
      }
      None => [self.longitude, self.latitude].serialize(serializer),
    }
  }
}

impl<'de> Deserialize<'de> for Position {
  /// Reads and validates a position from two or three numeric ordinates.
  fn deserialize<D: Deserializer<'de>>(
    deserializer: D,
  ) -> Result<Self, D::Error> {
    let values = Vec::<f64>::deserialize(deserializer)?;
    match *values.as_slice() {
      [longitude, latitude, altitude] => {
        Self::new(longitude, latitude, Some(altitude))
      }
      [longitude, latitude] => Self::new(longitude, latitude, None),
      _ => None,
    }
    .ok_or_else(|| {
      de::Error::custom("expected two or three valid position ordinates")
    })
  }
}

/// A line with at least two positions. Repeated positions are allowed.
///
/// ```compile_fail
/// use rhizome::geometry::LineString;
/// let invalid = LineString(Vec::new());
/// ```
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct LineString(Vec<Position>);

impl LineString {
  /// Creates a line if there are at least two positions.
  pub fn new(positions: Vec<Position>) -> Option<Self> {
    (positions.len() >= 2).then_some(Self(positions))
  }

  /// Returns the positions in their original order.
  pub fn positions(&self) -> &[Position] {
    &self.0
  }
}

impl<'de> Deserialize<'de> for LineString {
  /// Reads a coordinate array and rejects lines with fewer than two positions.
  fn deserialize<D: Deserializer<'de>>(
    deserializer: D,
  ) -> Result<Self, D::Error> {
    Self::new(Vec::deserialize(deserializer)?).ok_or_else(|| {
      de::Error::custom("a line requires at least two positions")
    })
  }
}

/// A polygon with an exterior ring followed by any interior rings.
///
/// ```compile_fail
/// use rhizome::geometry::Polygon;
/// let invalid = Polygon(vec![Vec::new()]);
/// ```
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Polygon(Vec<Vec<Position>>);

impl Polygon {
  /// Accepts an empty polygon or rings of at least four positions whose endpoints match, including altitude.
  pub fn new(rings: Vec<Vec<Position>>) -> Option<Self> {
    rings
      .iter()
      .all(|ring| ring.len() >= 4 && ring.first() == ring.last())
      .then_some(Self(rings))
  }

  /// Returns the exterior ring and holes in `GeoJSON` order.
  pub fn rings(&self) -> &[Vec<Position>] {
    &self.0
  }
}

impl<'de> Deserialize<'de> for Polygon {
  /// Reads polygon rings and validates their length and closure.
  fn deserialize<D: Deserializer<'de>>(
    deserializer: D,
  ) -> Result<Self, D::Error> {
    Self::new(Vec::deserialize(deserializer)?).ok_or_else(|| {
      de::Error::custom(
        "polygon rings require at least four positions and must close exactly",
      )
    })
  }
}

/// The seven `GeoJSON` geometry types with planar predicates that ignore altitude and antimeridian wrapping.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Geometry {
  /// A single position.
  Point {
    /// Point coordinates.
    coordinates: Position,
  },
  /// A collection of positions.
  MultiPoint {
    /// Point coordinates.
    coordinates: Vec<Position>,
  },
  /// A line through at least two positions.
  LineString {
    /// The line's coordinates.
    coordinates: LineString,
  },
  /// A collection of lines.
  MultiLineString {
    /// The component lines.
    coordinates: Vec<LineString>,
  },
  /// A polygon with an exterior and optional holes.
  Polygon {
    /// The polygon's rings.
    coordinates: Polygon,
  },
  /// A collection of polygons.
  MultiPolygon {
    /// The component polygons.
    coordinates: Vec<Polygon>,
  },
  /// A mixed or nested collection whose members can together contain a target.
  GeometryCollection {
    /// The component geometries.
    geometries: Vec<Geometry>,
  },
}

impl Geometry {
  const DE9_IM_INTERSECTION_PATTERN: &'static str = "T********";

  /// Checks planar validity, including ring self-intersections and hole placement, before spatial comparisons.
  pub fn is_valid(&self) -> bool {
    topology::is_valid(self)
  }

  /// Check whenever `other` `Geometry` intersects with this geometry.
  pub fn intersects(&self, other: &Self) -> bool {
    topology::relate(self, other).is_intersects()
  }

  /// Returns whether the other geometry is covered by this geometry and their interiors intersect.
  pub fn contains(&self, other: &Self) -> bool {
    topology::relate(self, other).is_contains()
  }

  /// Returns whether the geometries' interiors have any points in common.
  pub fn interior_intersects(&self, other: &Self) -> bool {
    topology::relate(self, other)
      .matches(Self::DE9_IM_INTERSECTION_PATTERN)
      .unwrap_or(false)
  }

  /// Returns whether the geometries touch without their interiors intersecting.
  pub fn is_neighbor(&self, other: &Self) -> bool {
    topology::relate(self, other).is_touches()
  }
}
