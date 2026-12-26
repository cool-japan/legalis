//! Map-based knowledge exploration for legal geographic data.
//!
//! This module provides tools for exploring legal knowledge graphs through
//! interactive maps, including GeoJSON export, tile generation, and spatial
//! visualization utilities.

use crate::LodResult;
use crate::geosparql::{Geometry, Jurisdiction, LegalZone};
use geo::algorithm::orient::{Direction, Orient};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// GeoJSON Feature Collection for legal data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeoJsonFeatureCollection {
    #[serde(rename = "type")]
    pub type_name: String,
    pub features: Vec<GeoJsonFeature>,
}

impl GeoJsonFeatureCollection {
    /// Creates a new empty feature collection
    pub fn new() -> Self {
        Self {
            type_name: "FeatureCollection".to_string(),
            features: Vec::new(),
        }
    }

    /// Adds a feature
    pub fn add_feature(&mut self, feature: GeoJsonFeature) {
        self.features.push(feature);
    }

    /// Converts to JSON string
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }
}

impl Default for GeoJsonFeatureCollection {
    fn default() -> Self {
        Self::new()
    }
}

/// GeoJSON Feature
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeoJsonFeature {
    #[serde(rename = "type")]
    pub type_name: String,
    pub id: Option<String>,
    pub geometry: GeoJsonGeometry,
    pub properties: HashMap<String, serde_json::Value>,
}

impl GeoJsonFeature {
    /// Creates a new feature
    pub fn new(geometry: GeoJsonGeometry) -> Self {
        Self {
            type_name: "Feature".to_string(),
            id: None,
            geometry,
            properties: HashMap::new(),
        }
    }

    /// Sets the feature ID
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Adds a property
    pub fn with_property(mut self, key: impl Into<String>, value: serde_json::Value) -> Self {
        self.properties.insert(key.into(), value);
        self
    }
}

/// GeoJSON Geometry
///
/// A `GeometryCollection` has its geometries, as GeoJSON objects, in
/// [`Self::coordinates`]; they are written as the member `geometries` that
/// RFC 7946 defines, and read from it.
#[derive(Debug, Clone)]
pub struct GeoJsonGeometry {
    pub type_name: String,
    pub coordinates: serde_json::Value,
}

const COLLECTION: &str = "GeometryCollection";

impl Serialize for GeoJsonGeometry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let member = if self.type_name == COLLECTION {
            "geometries"
        } else {
            "coordinates"
        };
        let mut geometry = serializer.serialize_struct("GeoJsonGeometry", 2)?;
        geometry.serialize_field("type", &self.type_name)?;
        geometry.serialize_field(member, &self.coordinates)?;
        geometry.end()
    }
}

impl<'de> Deserialize<'de> for GeoJsonGeometry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Members {
            #[serde(rename = "type")]
            type_name: String,
            coordinates: Option<serde_json::Value>,
            geometries: Option<serde_json::Value>,
        }
        let members = Members::deserialize(deserializer)?;
        let (value, member) = if members.type_name == COLLECTION {
            (members.geometries, "geometries")
        } else {
            (members.coordinates, "coordinates")
        };
        Ok(Self {
            coordinates: value.ok_or_else(|| serde::de::Error::missing_field(member))?,
            type_name: members.type_name,
        })
    }
}

impl GeoJsonGeometry {
    /// Creates a Point geometry
    pub fn point(lon: f64, lat: f64) -> Self {
        Self {
            type_name: "Point".to_string(),
            coordinates: serde_json::json!([lon, lat]),
        }
    }

    /// Creates a Polygon geometry
    pub fn polygon(coords: Vec<Vec<[f64; 2]>>) -> Self {
        Self {
            type_name: "Polygon".to_string(),
            coordinates: serde_json::json!(coords),
        }
    }

    /// Creates a LineString geometry
    pub fn line_string(coords: Vec<[f64; 2]>) -> Self {
        Self {
            type_name: "LineString".to_string(),
            coordinates: serde_json::json!(coords),
        }
    }

    /// Creates a MultiPolygon geometry
    pub fn multi_polygon(coords: Vec<Vec<Vec<[f64; 2]>>>) -> Self {
        Self {
            type_name: "MultiPolygon".to_string(),
            coordinates: serde_json::json!(coords),
        }
    }
}

/// Converts a Jurisdiction to GeoJSON Feature
///
/// A boundary that cannot be converted gives the feature an empty
/// `GeometryCollection` and a property `geometry_error` with the reason;
/// [`try_jurisdiction_to_geojson`] returns it as an error.
pub fn jurisdiction_to_geojson(jurisdiction: &Jurisdiction) -> GeoJsonFeature {
    match geometry_to_geojson(&jurisdiction.boundary) {
        Ok(geometry) => jurisdiction_feature(jurisdiction, geometry),
        Err(error) => jurisdiction_feature(jurisdiction, no_geometry())
            .with_property("geometry_error", serde_json::json!(error.to_string())),
    }
}

/// Converts a Jurisdiction to GeoJSON Feature
///
/// # Errors
///
/// As [`geometry_to_geojson`].
pub fn try_jurisdiction_to_geojson(jurisdiction: &Jurisdiction) -> LodResult<GeoJsonFeature> {
    let geometry = geometry_to_geojson(&jurisdiction.boundary)?;
    Ok(jurisdiction_feature(jurisdiction, geometry))
}

fn jurisdiction_feature(jurisdiction: &Jurisdiction, geometry: GeoJsonGeometry) -> GeoJsonFeature {
    GeoJsonFeature::new(geometry)
        .with_id(&jurisdiction.uri)
        .with_property("name", serde_json::json!(&jurisdiction.name))
        .with_property("type", serde_json::json!(&jurisdiction.jurisdiction_type))
        .with_property("uri", serde_json::json!(&jurisdiction.uri))
}

/// Converts a LegalZone to GeoJSON Feature
///
/// An extent that cannot be converted is treated as
/// [`jurisdiction_to_geojson`] treats a boundary; see
/// [`try_legal_zone_to_geojson`].
pub fn legal_zone_to_geojson(zone: &LegalZone) -> GeoJsonFeature {
    match geometry_to_geojson(&zone.extent) {
        Ok(geometry) => zone_feature(zone, geometry),
        Err(error) => zone_feature(zone, no_geometry())
            .with_property("geometry_error", serde_json::json!(error.to_string())),
    }
}

/// Converts a LegalZone to GeoJSON Feature
///
/// # Errors
///
/// As [`geometry_to_geojson`].
pub fn try_legal_zone_to_geojson(zone: &LegalZone) -> LodResult<GeoJsonFeature> {
    let geometry = geometry_to_geojson(&zone.extent)?;
    Ok(zone_feature(zone, geometry))
}

fn zone_feature(zone: &LegalZone, geometry: GeoJsonGeometry) -> GeoJsonFeature {
    let mut feature = GeoJsonFeature::new(geometry)
        .with_id(&zone.uri)
        .with_property("name", serde_json::json!(&zone.name))
        .with_property("zone_type", serde_json::json!(&zone.zone_type))
        .with_property("jurisdiction", serde_json::json!(&zone.jurisdiction))
        .with_property("uri", serde_json::json!(&zone.uri));

    if !zone.regulations.is_empty() {
        feature = feature.with_property("regulations", serde_json::json!(&zone.regulations));
    }

    feature
}

/// A geometry with nothing in it.
fn no_geometry() -> GeoJsonGeometry {
    GeoJsonGeometry {
        type_name: COLLECTION.to_string(),
        coordinates: serde_json::json!([]),
    }
}

/// Converts the WKT of a geometry to a GeoJSON geometry (RFC 7946): all
/// geometry types, with the exterior rings of polygons counterclockwise.
///
/// # Errors
///
/// [`crate::LodError::SerializationError`] when the text is not a valid
/// geometry on the Earth, and [`crate::LodError::is_unsupported`] when it is
/// in another reference system than WGS 84, which is the only one GeoJSON
/// has.
pub fn geometry_to_geojson(geometry: &Geometry) -> LodResult<GeoJsonGeometry> {
    let shape = geometry.shape()?;
    shape.need_degrees()?;
    convert(shape.geometry())
}

fn convert(geometry: &geo::Geometry<f64>) -> LodResult<GeoJsonGeometry> {
    use geo::Geometry as G;
    let position = |c: &geo::Coord<f64>| [c.x, c.y];
    let line = |l: &geo::LineString<f64>| l.0.iter().map(position).collect::<Vec<_>>();
    let polygon = |p: &geo::Polygon<f64>| {
        let p = p.orient(Direction::Default);
        std::iter::once(p.exterior())
            .chain(p.interiors())
            .map(line)
            .collect::<Vec<_>>()
    };
    let (type_name, coordinates) = match geometry {
        G::Point(p) => ("Point", serde_json::json!(position(&p.0))),
        G::LineString(l) => ("LineString", serde_json::json!(line(l))),
        G::Polygon(p) => ("Polygon", serde_json::json!(polygon(p))),
        G::MultiPoint(m) => (
            "MultiPoint",
            serde_json::json!(m.0.iter().map(|p| position(&p.0)).collect::<Vec<_>>()),
        ),
        G::MultiLineString(m) => (
            "MultiLineString",
            serde_json::json!(m.0.iter().map(line).collect::<Vec<_>>()),
        ),
        G::MultiPolygon(m) => (
            "MultiPolygon",
            serde_json::json!(m.0.iter().map(polygon).collect::<Vec<_>>()),
        ),
        G::GeometryCollection(c) => {
            let members = c.0.iter().map(convert).collect::<LodResult<Vec<_>>>()?;
            (COLLECTION, serde_json::json!(members))
        }
        G::Line(_) | G::Rect(_) | G::Triangle(_) => {
            return Err(crate::LodError::unsupported(
                "a geometry that well-known text does not describe",
            ));
        }
    };
    Ok(GeoJsonGeometry {
        type_name: type_name.to_string(),
        coordinates,
    })
}

/// Map layer definition for organizing features
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapLayer {
    /// Layer name
    pub name: String,
    /// Layer type (jurisdictions, zones, etc.)
    pub layer_type: String,
    /// Feature collection
    pub features: GeoJsonFeatureCollection,
    /// Layer styling (optional)
    pub style: Option<LayerStyle>,
}

impl MapLayer {
    /// Creates a new map layer
    pub fn new(name: impl Into<String>, layer_type: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            layer_type: layer_type.into(),
            features: GeoJsonFeatureCollection::new(),
            style: None,
        }
    }

    /// Adds a feature to the layer
    pub fn add_feature(&mut self, feature: GeoJsonFeature) {
        self.features.add_feature(feature);
    }

    /// Sets the layer style
    pub fn with_style(mut self, style: LayerStyle) -> Self {
        self.style = Some(style);
        self
    }

    /// Converts to JSON
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }
}

/// Layer styling information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayerStyle {
    /// Fill color (hex)
    pub fill_color: Option<String>,
    /// Stroke color (hex)
    pub stroke_color: Option<String>,
    /// Stroke width
    pub stroke_width: Option<f64>,
    /// Fill opacity (0.0 to 1.0)
    pub fill_opacity: Option<f64>,
}

impl LayerStyle {
    /// Creates a new layer style
    pub fn new() -> Self {
        Self {
            fill_color: None,
            stroke_color: None,
            stroke_width: None,
            fill_opacity: None,
        }
    }

    /// Sets fill color
    pub fn with_fill_color(mut self, color: impl Into<String>) -> Self {
        self.fill_color = Some(color.into());
        self
    }

    /// Sets stroke color
    pub fn with_stroke_color(mut self, color: impl Into<String>) -> Self {
        self.stroke_color = Some(color.into());
        self
    }
}

impl Default for LayerStyle {
    fn default() -> Self {
        Self::new()
    }
}

/// Interactive map configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapConfig {
    /// Map title
    pub title: String,
    /// Center coordinates [lon, lat]
    pub center: [f64; 2],
    /// Zoom level
    pub zoom: u8,
    /// Map layers
    pub layers: Vec<MapLayer>,
}

impl MapConfig {
    /// Creates a new map configuration
    pub fn new(title: impl Into<String>, center: [f64; 2], zoom: u8) -> Self {
        Self {
            title: title.into(),
            center,
            zoom,
            layers: Vec::new(),
        }
    }

    /// Adds a layer
    pub fn add_layer(&mut self, layer: MapLayer) {
        self.layers.push(layer);
    }

    /// Exports to Leaflet HTML
    pub fn to_leaflet_html(&self) -> String {
        let mut html = String::new();

        html.push_str("<!DOCTYPE html>\n<html>\n<head>\n");
        html.push_str(&format!(
            "  <title>{}</title>\n",
            crate::rdfa::escape_html(&self.title)
        ));
        html.push_str("  <meta charset=\"utf-8\" />\n");
        html.push_str(
            "  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n",
        );
        html.push_str("  <link rel=\"stylesheet\" href=\"https://unpkg.com/leaflet@1.9.4/dist/leaflet.css\" />\n");
        html.push_str(
            "  <script src=\"https://unpkg.com/leaflet@1.9.4/dist/leaflet.js\"></script>\n",
        );
        html.push_str("  <style>\n    #map { height: 600px; }\n  </style>\n");
        html.push_str("</head>\n<body>\n");
        html.push_str(&format!(
            "  <h1>{}</h1>\n",
            crate::rdfa::escape_html(&self.title)
        ));
        html.push_str("  <div id=\"map\"></div>\n");
        html.push_str("  <script>\n");
        html.push_str(&format!(
            "    var map = L.map('map').setView([{}, {}], {});\n",
            self.center[1], self.center[0], self.zoom
        ));
        html.push_str("    L.tileLayer('https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png', {\n");
        html.push_str("      attribution: '&copy; OpenStreetMap contributors'\n");
        html.push_str("    }).addTo(map);\n\n");

        // Add layers
        html.push_str("    function text(value) {\n");
        html.push_str("      var node = document.createElement('div');\n");
        html.push_str("      node.textContent = String(value);\n");
        html.push_str("      return node.innerHTML;\n");
        html.push_str("    }\n");
        for (i, layer) in self.layers.iter().enumerate() {
            // Names of layers can hold any character, so they are not used
            // as names of variables.
            if let Ok(geojson) = layer.features.to_json() {
                html.push_str(&format!(
                    "    var layer_{i} = {}; // {}\n",
                    script_json(&geojson),
                    script_json(&serde_json::Value::from(layer.name.as_str()).to_string())
                ));
                html.push_str(&format!("    L.geoJSON(layer_{i}, {{\n"));
                html.push_str("      onEachFeature: function(feature, layer) {\n");
                html.push_str(
                    "        var popupContent = '<h3>' + text(feature.properties.name) + '</h3>';\n",
                );
                html.push_str("        for (var key in feature.properties) {\n");
                html.push_str("          if (key !== 'name') {\n");
                html.push_str("            popupContent += '<b>' + text(key) + ':</b> ' + text(feature.properties[key]) + '<br>';\n");
                html.push_str("          }\n");
                html.push_str("        }\n");
                html.push_str("        layer.bindPopup(popupContent);\n");
                html.push_str("      }\n");
                html.push_str("    }).addTo(map);\n\n");
            }
        }

        html.push_str("  </script>\n");
        html.push_str("</body>\n</html>\n");

        html
    }

    /// Exports configuration to JSON
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }
}

/// JSON for a script element, which `</script>` or `<!--` in a string would
/// end or change.
fn script_json(json: &str) -> String {
    json.replace('<', "\\u003c")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_geojson_point() {
        let geom = GeoJsonGeometry::point(139.6917, 35.6895);
        assert_eq!(geom.type_name, "Point");
    }

    #[test]
    fn test_geojson_feature() {
        let geom = GeoJsonGeometry::point(139.6917, 35.6895);
        let feature = GeoJsonFeature::new(geom)
            .with_id("tokyo-tower")
            .with_property("name", serde_json::json!("Tokyo Tower"));

        assert_eq!(feature.id, Some("tokyo-tower".to_string()));
        assert_eq!(
            feature.properties.get("name"),
            Some(&serde_json::json!("Tokyo Tower"))
        );
    }

    #[test]
    fn test_feature_collection() {
        let mut collection = GeoJsonFeatureCollection::new();
        let geom = GeoJsonGeometry::point(139.6917, 35.6895);
        let feature = GeoJsonFeature::new(geom).with_id("test");
        collection.add_feature(feature);

        assert_eq!(collection.features.len(), 1);
        assert_eq!(collection.type_name, "FeatureCollection");
    }

    fn of(wkt: &str) -> LodResult<serde_json::Value> {
        let geometry = Geometry {
            wkt: wkt.to_string(),
            ..Geometry::point(0.0, 0.0)
        };
        Ok(serde_json::to_value(geometry_to_geojson(&geometry)?).expect("JSON"))
    }

    #[test]
    fn every_geometry_type_is_converted() {
        for (wkt, expected) in [
            (
                "POINT (139.5 35.5)",
                serde_json::json!({"type": "Point", "coordinates": [139.5, 35.5]}),
            ),
            (
                "LINESTRING (0 0, 1 1)",
                serde_json::json!({"type": "LineString", "coordinates": [[0.0, 0.0], [1.0, 1.0]]}),
            ),
            (
                // Clockwise in the text, counterclockwise in GeoJSON.
                "POLYGON ((0 0, 0 1, 1 1, 1 0, 0 0))",
                serde_json::json!({"type": "Polygon", "coordinates":
                    [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]]]}),
            ),
            (
                "MULTIPOINT ((1 2), (3 4))",
                serde_json::json!({"type": "MultiPoint", "coordinates": [[1.0, 2.0], [3.0, 4.0]]}),
            ),
            (
                "MULTILINESTRING ((0 0, 1 0), (2 0, 3 0))",
                serde_json::json!({"type": "MultiLineString", "coordinates":
                    [[[0.0, 0.0], [1.0, 0.0]], [[2.0, 0.0], [3.0, 0.0]]]}),
            ),
            (
                "MULTIPOLYGON (((0 0, 1 0, 1 1, 0 0)), ((5 5, 6 5, 6 6, 5 5)))",
                serde_json::json!({"type": "MultiPolygon", "coordinates": [
                    [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 0.0]]],
                    [[[5.0, 5.0], [6.0, 5.0], [6.0, 6.0], [5.0, 5.0]]]]}),
            ),
        ] {
            assert_eq!(of(wkt).ok(), Some(expected), "{wkt}");
        }
    }

    #[test]
    fn what_is_no_geometry_on_the_earth_is_refused() {
        for wkt in ["", "POINT", "POINT (200 0)", "POINT (0 91)", "(1 2)"] {
            assert!(of(wkt).is_err(), "{wkt}");
        }
        let mercator = Geometry::point(1.0, 1.0)
            .with_crs(crate::geosparql::CoordinateReferenceSystem::web_mercator());
        assert!(geometry_to_geojson(&mercator).is_err_and(|e| e.is_unsupported()));
    }

    #[test]
    fn a_collection_reads_back() {
        let value = of("GEOMETRYCOLLECTION (POINT (1 2))").expect("converted");
        let read: GeoJsonGeometry = serde_json::from_value(value.clone()).expect("read");
        assert_eq!(serde_json::to_value(read).expect("JSON"), value);
        let without = serde_json::json!({"type": "Point"});
        assert!(serde_json::from_value::<GeoJsonGeometry>(without).is_err());
    }

    #[test]
    fn test_map_layer() {
        let mut layer = MapLayer::new("Jurisdictions", "jurisdiction");
        let geom = GeoJsonGeometry::point(139.6917, 35.6895);
        let feature = GeoJsonFeature::new(geom).with_id("tokyo");
        layer.add_feature(feature);

        assert_eq!(layer.features.features.len(), 1);
    }

    #[test]
    fn test_layer_style() {
        let style = LayerStyle::new()
            .with_fill_color("#FF0000")
            .with_stroke_color("#000000");

        assert_eq!(style.fill_color, Some("#FF0000".to_string()));
        assert_eq!(style.stroke_color, Some("#000000".to_string()));
    }

    #[test]
    fn test_map_config() {
        let mut config = MapConfig::new("Legal Zones Map", [139.6917, 35.6895], 10);
        let layer = MapLayer::new("Test Layer", "test");
        config.add_layer(layer);

        assert_eq!(config.layers.len(), 1);
        assert_eq!(config.title, "Legal Zones Map");
    }

    #[test]
    fn test_leaflet_html_generation() {
        let config = MapConfig::new("Test Map", [0.0, 0.0], 5);
        let html = config.to_leaflet_html();

        assert!(html.contains("<!DOCTYPE html>"));
        assert!(html.contains("leaflet"));
        assert!(html.contains("Test Map"));
    }
}
