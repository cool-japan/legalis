//! The graph as a three-dimensional model in glTF 2.0
//! (<https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html>).
//!
//! Every node of the graph is a cube with its name, every kind of edge one
//! mesh of lines. The functions that can be called from outside are at the
//! top, what they call below them, the variables at the bottom.

use std::f32::consts::TAU;

use legalis_crypto::encoding::base64_encode;
use serde_json::{Value, json};

use super::render::color;
use super::{ContractGraph, EdgeKind, NodeKind};

/// Distance of neighbours on a level, in edges of a cube.
const GAP: f32 = 2.5;
/// Distance of two levels.
const STEP: f32 = 4.0;

/// The faces of a cube with edge 1: the normal, and two directions whose
/// cross product is the normal.
const FACES: [[[f32; 3]; 3]; 6] = [
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    [[-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
    [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
    [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
    [[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    [[0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
];

/// The binary part and what describes it.
#[derive(Default)]
struct Buffer {
    bytes: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Buffer {
    fn view(&mut self, bytes: &[u8], target: u32) -> usize {
        self.views.push(json!({
            "buffer": 0,
            "byteOffset": self.bytes.len(),
            "byteLength": bytes.len(),
            "target": target,
        }));
        self.bytes.extend_from_slice(bytes);
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
        self.views.len() - 1
    }

    /// The position of the accessor of a list of vectors.
    fn vectors(&mut self, all: &[[f32; 3]]) -> usize {
        let bytes: Vec<u8> = all.iter().flatten().flat_map(|x| x.to_le_bytes()).collect();
        let view = self.view(&bytes, 34962);
        let limit = |start: f32, pick: fn(f32, f32) -> f32| {
            all.iter().fold([start; 3], |out, v| {
                [pick(out[0], v[0]), pick(out[1], v[1]), pick(out[2], v[2])]
            })
        };
        self.accessors.push(json!({
            "bufferView": view,
            "componentType": 5126,
            "count": all.len(),
            "type": "VEC3",
            "min": limit(f32::INFINITY, f32::min),
            "max": limit(f32::NEG_INFINITY, f32::max),
        }));
        self.accessors.len() - 1
    }

    fn indices(&mut self, all: &[u16]) -> usize {
        let bytes: Vec<u8> = all.iter().flat_map(|x| x.to_le_bytes()).collect();
        let view = self.view(&bytes, 34963);
        self.accessors.push(json!({
            "bufferView": view,
            "componentType": 5123,
            "count": all.len(),
            "type": "SCALAR",
        }));
        self.accessors.len() - 1
    }
}

fn material(name: &str, hex: &str) -> Value {
    // sRGB to linear, as the format asks for.
    let channel = |at: usize| {
        let byte = u8::from_str_radix(hex.get(at..at + 2).unwrap_or("80"), 16).unwrap_or(128);
        let c = f32::from(byte) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    json!({
        "name": name,
        "pbrMetallicRoughness": {
            "baseColorFactor": [channel(1), channel(3), channel(5), 1.0],
            "metallicFactor": 0.0,
            "roughnessFactor": 0.8,
        },
    })
}

impl ContractGraph {
    /// Where each node is, with the lowest at height 0 and no two closer
    /// than [`GAP`].
    pub(super) fn places(&self) -> Vec<[f32; 3]> {
        let levels = self.levels();
        let deepest = levels.values().copied().max().unwrap_or(0);
        let row = |at: usize| match self.nodes[at].kind {
            NodeKind::Variable => deepest + 2,
            NodeKind::External => deepest + 3,
            // What nothing calls is below what is called.
            _ => levels.get(&at).copied().unwrap_or(deepest + 1),
        };
        let mut rows: Vec<Vec<usize>> = vec![Vec::new(); deepest + 4];
        for at in 0..self.nodes.len() {
            rows[row(at)].push(at);
        }
        rows.retain(|row| !row.is_empty());
        let mut out = vec![[0.0; 3]; self.nodes.len()];
        let last = rows.len().saturating_sub(1);
        for (level, row) in rows.iter().enumerate() {
            let count = row.len() as f32;
            // The chord between neighbours on the circle is GAP.
            let radius = if row.len() > 1 {
                GAP / (2.0 * (TAU / count / 2.0).sin())
            } else {
                0.0
            };
            for (number, at) in row.iter().enumerate() {
                let angle = TAU * number as f32 / count;
                out[*at] = [
                    radius * angle.cos(),
                    STEP * (last - level) as f32,
                    radius * angle.sin(),
                ];
            }
        }
        out
    }

    /// The graph as a model in glTF 2.0 with its data inside. Its longest
    /// side measures `metres`, and it stands on the ground. The name of a
    /// function or variable is the name of its node, which viewers list; the
    /// model has no writing in it.
    #[must_use]
    pub fn gltf(&self, metres: f32) -> Value {
        let places = self.places();
        let mut buffer = Buffer::default();
        let mut corners = Vec::new();
        let mut normals = Vec::new();
        let mut indices: Vec<u16> = Vec::new();
        for ([normal, u, v], first) in FACES.iter().zip((0_u16..).step_by(4)) {
            for (a, b) in [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)] {
                corners.push([0, 1, 2].map(|i| normal[i] * 0.5 + u[i] * a + v[i] * b));
                normals.push(*normal);
            }
            indices.extend([0, 1, 2, 0, 2, 3].map(|i| first + i));
        }
        let corners = buffer.vectors(&corners);
        let normals = buffer.vectors(&normals);
        let indices = buffer.indices(&indices);
        let mut materials = Vec::new();
        let mut meshes = Vec::new();
        for kind in NodeKind::ALL {
            materials.push(material(kind.label(), color(kind)));
            meshes.push(json!({
                "name": kind.label(),
                "primitives": [{
                    "attributes": {"POSITION": corners, "NORMAL": normals},
                    "indices": indices,
                    "material": materials.len() - 1,
                }],
            }));
        }
        // Node 0 holds all others and gives them their size.
        let mut nodes = vec![Value::Null];
        for ((node, place), title) in self.nodes.iter().zip(&places).zip(self.all_titles()) {
            let mesh = NodeKind::ALL.iter().position(|kind| *kind == node.kind);
            nodes.push(json!({
                "name": title,
                "mesh": mesh,
                "translation": place,
                "extras": {
                    "kind": node.kind.label(),
                    "line": node.line,
                    "declaration": node.declaration,
                },
            }));
        }
        for (kind, hex) in EdgeKind::ALL
            .into_iter()
            .zip(["#222222", "#3a86ff", "#d00000"])
        {
            let ends: Vec<[f32; 3]> = self
                .edges
                .iter()
                .filter(|e| e.kind == kind && e.from != e.to)
                .flat_map(|e| [places[e.from], places[e.to]])
                .collect();
            if ends.is_empty() {
                continue;
            }
            let ends = buffer.vectors(&ends);
            materials.push(material(kind.label(), hex));
            meshes.push(json!({
                "name": kind.label(),
                "primitives": [{
                    "attributes": {"POSITION": ends},
                    "mode": 1,
                    "material": materials.len() - 1,
                }],
            }));
            nodes.push(json!({"name": kind.label(), "mesh": meshes.len() - 1}));
        }
        let extent = (0..3)
            .map(|axis| {
                let all = places.iter().map(|p| p[axis]);
                let high = all.clone().fold(f32::NEG_INFINITY, f32::max);
                high - all.fold(f32::INFINITY, f32::min) + 1.0
            })
            .fold(1.0, f32::max);
        let scale = metres / extent;
        let mut root = json!({
            "name": self.contract,
            "scale": [scale, scale, scale],
            "translation": [0.0, scale * 0.5, 0.0],
        });
        if nodes.len() > 1 {
            root["children"] = json!((1..nodes.len()).collect::<Vec<_>>());
        }
        nodes[0] = root;
        json!({
            "asset": {"version": "2.0", "generator": "legalis-chain"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": nodes,
            "meshes": meshes,
            "materials": materials,
            "accessors": buffer.accessors,
            "bufferViews": buffer.views,
            "buffers": [{
                "byteLength": buffer.bytes.len(),
                "uri": format!(
                    "data:application/octet-stream;base64,{}",
                    base64_encode(&buffer.bytes)
                ),
            }],
        })
    }
}
