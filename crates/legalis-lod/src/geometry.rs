//! Computing with geometries: parsing WKT and evaluating the Simple Features
//! relations.
//!
//! Relations are computed from the DE-9IM matrix of the two geometries (the
//! `geo` crate), with coordinates read as points of a plane. A geometry that
//! crosses the 180th meridian therefore has to be given as two parts.
//!
//! # Coordinate order
//!
//! A `geo:wktLiteral` without a reference system is in CRS84, that is
//! longitude before latitude, and so are the constructors of
//! [`crate::geosparql::Geometry`]. A literal that names
//! `http://www.opengis.net/def/crs/EPSG/0/4326` has latitude first, as that
//! system defines, and is turned around when it is read.

use crate::geosparql::{Geometry, SpatialRelation};
use crate::types::{LodError, LodResult};
use geo::algorithm::{Validation, relate::Relate};
use geo::{
    Closest, CoordsIter, Distance, GeodesicArea, Haversine, HaversineClosestPoint, Intersects,
    MapCoords, Point,
};
use std::str::FromStr;

/// CRS84: WGS 84 with longitude before latitude.
pub const CRS84: &str = "http://www.opengis.net/def/crs/OGC/1.3/CRS84";
const EPSG_4326: &str = "http://www.opengis.net/def/crs/EPSG/0/4326";
/// Longest WKT text accepted.
pub const MAX_WKT_LENGTH: usize = 1 << 20;

/// A parsed, valid geometry with its reference system.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    geometry: geo::Geometry<f64>,
    crs: String,
}

impl Shape {
    /// Reads the text of a `geo:wktLiteral`: an optional `<crs>` and WKT.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the text is not WKT, or the
    /// geometry is empty, has a coordinate that is not finite or is not
    /// valid under Simple Features (such as a ring that crosses itself).
    pub fn parse(literal: &str) -> LodResult<Self> {
        let text = literal.trim_start();
        let (crs, wkt) = match text.strip_prefix('<') {
            None => (CRS84, text),
            Some(rest) => rest
                .split_once('>')
                .ok_or_else(|| wrong("the reference system has no closing '>'"))?,
        };
        let mut shape = Self::from_wkt(wkt, crs)?;
        if shape.crs == EPSG_4326 {
            shape.geometry = shape.geometry.map_coords(|c| geo::Coord { x: c.y, y: c.x });
            shape.crs = CRS84.to_string();
        }
        Ok(shape)
    }

    fn from_wkt(text: &str, crs: &str) -> LodResult<Self> {
        if text.len() > MAX_WKT_LENGTH {
            return Err(wrong(format!("WKT longer than {MAX_WKT_LENGTH} bytes")));
        }
        if !is_one_group(text) {
            return Err(wrong("text after the geometry, or unbalanced brackets"));
        }
        let parsed = wkt::Wkt::<f64>::from_str(text).map_err(wrong)?;
        let geometry = geo::Geometry::<f64>::try_from(parsed).map_err(wrong)?;
        if geometry.coords_count() == 0 {
            return Err(wrong("an empty geometry"));
        }
        if geometry
            .coords_iter()
            .any(|c| !c.x.is_finite() || !c.y.is_finite())
        {
            return Err(wrong("a coordinate that is not finite"));
        }
        // -0 and 0 are one place, but `geo` orders them as two and panics
        // where both occur; adding 0 leaves every other number as it is.
        let geometry = geometry.map_coords(|c| geo::Coord {
            x: c.x + 0.0,
            y: c.y + 0.0,
        });
        geometry.check_validation().map_err(wrong)?;
        Ok(Self {
            geometry,
            crs: crs.to_string(),
        })
    }

    /// The geometry itself, for the converters of this crate.
    pub(crate) fn geometry(&self) -> &geo::Geometry<f64> {
        &self.geometry
    }

    /// The reference system.
    #[must_use]
    pub fn crs(&self) -> &str {
        &self.crs
    }

    fn matrix(&self, other: &Self) -> LodResult<geo::algorithm::relate::IntersectionMatrix> {
        self.same_crs(other)?;
        Ok(self.geometry.relate(&other.geometry))
    }

    fn same_crs(&self, other: &Self) -> LodResult<()> {
        if self.crs == other.crs {
            Ok(())
        } else {
            Err(LodError::unsupported(format!(
                "relating geometries in {} and {}: coordinate transformation",
                self.crs, other.crs
            )))
        }
    }

    /// Whether `self relation other` holds.
    ///
    /// # Errors
    ///
    /// [`LodError::unsupported`] when the reference systems differ.
    pub fn relates(&self, relation: SpatialRelation, other: &Self) -> LodResult<bool> {
        let matrix = self.matrix(other)?;
        Ok(match relation {
            SpatialRelation::Within => matrix.is_within(),
            SpatialRelation::Contains => matrix.is_contains(),
            SpatialRelation::Intersects => matrix.is_intersects(),
            SpatialRelation::Equals => matrix.is_equal_topo(),
            SpatialRelation::Disjoint => matrix.is_disjoint(),
            SpatialRelation::Touches => matrix.is_touches(),
            SpatialRelation::Crosses => matrix.is_crosses(),
            SpatialRelation::Overlaps => matrix.is_overlaps(),
        })
    }

    /// The most specific relation that holds. (`Intersects` is the answer
    /// only where none of the others describes how two geometries meet.)
    ///
    /// # Errors
    ///
    /// [`LodError::unsupported`] when the reference systems differ.
    pub fn relation(&self, other: &Self) -> LodResult<SpatialRelation> {
        let matrix = self.matrix(other)?;
        Ok(if matrix.is_disjoint() {
            SpatialRelation::Disjoint
        } else if matrix.is_equal_topo() {
            SpatialRelation::Equals
        } else if matrix.is_within() {
            SpatialRelation::Within
        } else if matrix.is_contains() {
            SpatialRelation::Contains
        } else if matrix.is_touches() {
            SpatialRelation::Touches
        } else if matrix.is_crosses() {
            SpatialRelation::Crosses
        } else if matrix.is_overlaps() {
            SpatialRelation::Overlaps
        } else {
            SpatialRelation::Intersects
        })
    }

    pub(crate) fn need_degrees(&self) -> LodResult<()> {
        if self.crs != CRS84 {
            return Err(LodError::unsupported(format!(
                "metric measures in the reference system {}",
                self.crs
            )));
        }
        if self
            .geometry
            .coords_iter()
            .any(|c| c.x.abs() > 180.0 || c.y.abs() > 90.0)
        {
            return Err(wrong("a coordinate outside of the Earth"));
        }
        Ok(())
    }

    /// The shortest distance in metres, on a sphere with the mean radius of
    /// the Earth (within about 0.5 % of the ellipsoid).
    ///
    /// # Errors
    ///
    /// [`LodError::unsupported`] when a geometry is not in CRS84, and
    /// [`LodError::SerializationError`] when a coordinate is out of range.
    pub fn distance_metres(&self, other: &Self) -> LodResult<f64> {
        self.need_degrees()?;
        other.need_degrees()?;
        if self.geometry.intersects(&other.geometry) {
            return Ok(0.0);
        }
        // Two geometries that do not meet are nearest at a vertex of one.
        let nearest = |from: &geo::Geometry<f64>, to: &geo::Geometry<f64>| {
            from.coords_iter()
                .filter_map(|c| {
                    let point = Point::from(c);
                    match to.haversine_closest_point(&point) {
                        Closest::Intersection(p) | Closest::SinglePoint(p) => {
                            Some(Haversine.distance(point, p))
                        }
                        Closest::Indeterminate => None,
                    }
                })
                .fold(f64::INFINITY, f64::min)
        };
        let distance =
            nearest(&self.geometry, &other.geometry).min(nearest(&other.geometry, &self.geometry));
        if distance.is_finite() {
            Ok(distance)
        } else {
            Err(wrong("the nearest point is not determined"))
        }
    }

    /// The area in square metres on the WGS 84 ellipsoid.
    ///
    /// # Errors
    ///
    /// As [`Self::distance_metres`].
    pub fn area_square_metres(&self) -> LodResult<f64> {
        self.need_degrees()?;
        Ok(self.geometry.geodesic_area_unsigned())
    }
}

/// Whether the brackets close at the end of the text and not before. (The
/// WKT parser ignores what follows a geometry.)
fn is_one_group(text: &str) -> bool {
    let text = text.trim_end();
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth <= 1 => return depth == 1 && at + 1 == text.len(),
            ')' => depth -= 1,
            _ => {}
        }
    }
    false
}

fn wrong(what: impl std::fmt::Display) -> LodError {
    LodError::SerializationError(format!("geometry: {what}"))
}

impl Geometry {
    /// Parses the WKT of this geometry. EPSG code 4326 is read with the
    /// longitude first, the order of the constructors of this type.
    ///
    /// # Errors
    ///
    /// As [`Shape::parse`].
    pub fn shape(&self) -> LodResult<Shape> {
        let crs = if self.crs.epsg_code == 4326 {
            CRS84.to_string()
        } else {
            self.crs.uri()
        };
        Shape::from_wkt(&self.wkt, &crs)
    }

    /// The text of the `geo:wktLiteral`, with the reference system in front
    /// unless it is the default one.
    #[must_use]
    pub fn wkt_literal(&self) -> String {
        if self.crs.epsg_code == 4326 {
            self.wkt.clone()
        } else {
            format!("<{}> {}", self.crs.uri(), self.wkt)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geosparql::CoordinateReferenceSystem;

    fn shape(text: &str) -> Shape {
        Shape::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn relations_follow_the_geometry() {
        use SpatialRelation::*;
        let square = shape("POLYGON ((0 0, 4 0, 4 4, 0 4, 0 0))");
        for (other, expected) in [
            ("POLYGON ((0 0, 0 4, 4 4, 4 0, 0 0))", Equals),
            ("POLYGON ((1 1, 2 1, 2 2, 1 2, 1 1))", Contains),
            ("POLYGON ((-1 -1, 9 -1, 9 9, -1 9, -1 -1))", Within),
            ("POLYGON ((2 2, 6 2, 6 6, 2 6, 2 2))", Overlaps),
            ("POLYGON ((4 0, 8 0, 8 4, 4 4, 4 0))", Touches),
            ("POLYGON ((5 5, 6 5, 6 6, 5 6, 5 5))", Disjoint),
            ("LINESTRING (-1 2, 5 2)", Crosses),
            ("POINT (0 0)", Touches),
            ("POINT (1 1)", Contains),
        ] {
            assert_eq!(
                square.relation(&shape(other)).ok(),
                Some(expected),
                "{other}"
            );
        }
        // The hole of a polygon is outside of it.
        let ring = shape("POLYGON ((0 0, 9 0, 9 9, 0 9, 0 0), (3 3, 6 3, 6 6, 3 6, 3 3))");
        assert_eq!(ring.relation(&shape("POINT (4 4)")).ok(), Some(Disjoint));
    }

    #[test]
    fn epsg_4326_has_the_latitude_first() {
        let tokyo = shape("POINT (139.69 35.68)");
        assert_eq!(
            tokyo,
            shape("<http://www.opengis.net/def/crs/EPSG/0/4326> POINT (35.68 139.69)")
        );
        let ours = Geometry::point(139.69, 35.68);
        assert_eq!(ours.shape().ok(), Some(tokyo));
    }

    #[test]
    fn different_reference_systems_are_not_compared() {
        let a = Geometry::point(0.0, 0.0);
        let b = a
            .clone()
            .with_crs(CoordinateReferenceSystem::web_mercator());
        let (a, b) = (shape(&a.wkt_literal()), shape(&b.wkt_literal()));
        assert!(a.relation(&b).is_err_and(|e| e.is_unsupported()));
        assert!(b.distance_metres(&b).is_err_and(|e| e.is_unsupported()));
    }

    #[test]
    fn bad_geometries_are_refused() {
        for text in [
            "",
            "POINT",
            "POINT EMPTY",
            "POINT (1e999 0)",
            "POINT (nan 0)",
            "CIRCLE (0 0, 1)",
            "POLYGON ((0 0, 1 1, 1 0, 0 1, 0 0))",
            "<http://www.opengis.net/def/crs/OGC/1.3/CRS84 POINT (0 0)",
            "POINT (0 0)\"^^geo:wktLiteral)",
        ] {
            assert!(Shape::parse(text).is_err(), "{text}");
        }
        let deep = format!(
            "{}POINT (0 0){}",
            "GEOMETRYCOLLECTION (".repeat(50_000),
            ")".repeat(50_000)
        );
        assert!(Shape::parse(&deep).is_err());
        assert!(shape("POINT (200 0)").area_square_metres().is_err());
    }

    #[test]
    fn measures_are_metric() {
        let tokyo = shape("POINT (139.6917 35.6895)");
        let osaka = shape("POINT (135.5023 34.6937)");
        let distance = tokyo.distance_metres(&osaka).expect("distance");
        assert!((390_000.0..400_000.0).contains(&distance), "{distance}");
        let degree = shape("POLYGON ((0 0, 1 0, 1 1, 0 1, 0 0))");
        let area = degree.area_square_metres().expect("area");
        assert!((1.225e10..1.235e10).contains(&area), "{area}");
        let east = degree
            .distance_metres(&shape("LINESTRING (2 -5, 2 5)"))
            .expect("distance");
        assert!((110_900.0..111_300.0).contains(&east), "{east}");
        assert_eq!(
            degree.distance_metres(&shape("POINT (0.5 0.5)")).ok(),
            Some(0.0)
        );
    }

    proptest::proptest! {
        #[test]
        fn damaged_wkt_never_panics(at in 0usize..60, c in "[0-9(), .eE+-]|\\PC") {
            let good = "POLYGON ((0 0, 4 0, 4 4, 0 4, 0 0), (1 1, 2 1, 2 2, 1 1))";
            let mut text: Vec<char> = good.chars().collect();
            let at = at.min(text.len() - 1);
            text.splice(at..=at, c.chars());
            if let Ok(damaged) = Shape::parse(&text.iter().collect::<String>()) {
                let _ = damaged.relation(&shape(good));
                let _ = damaged.distance_metres(&shape("POINT (9 9)"));
                let _ = damaged.area_square_metres();
            }
        }
    }
}
