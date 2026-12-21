# legalis-viz

Visualization engine for legal statutes.

## Overview

`legalis-viz` provides visualization capabilities for legal documents including decision trees, flowcharts, dependency graphs, and discretionary zone highlighting.

## Features

- **Decision Trees**: Visualize eligibility determination logic
- **Dependency Graphs**: Show relationships between statutes
- **Multiple Formats**: Mermaid, GraphViz DOT, ASCII art
- **Discretion Highlighting**: Mark areas requiring human judgment

## Output Formats

| Format | Use Case |
|--------|----------|
| Mermaid | Web integration, GitHub markdown |
| GraphViz DOT | Professional diagrams, PDF export |
| ASCII Tree | Terminal display, plain text |
| ASCII Box | Compact terminal display |
| PNG (`png-export` feature) | Raster images via `to_png()` |

### PNG export

The optional `png-export` feature renders the SVG output to PNG in Pure
Rust: `usvg` parses the SVG, the crate's own rasteriser draws it with
`tiny-skia` (built without its PNG codec) and `oxiarc-png` encodes the
result. No `png`, `flate2` or `resvg` crate is compiled in. The rasteriser
supports paths, gradients, patterns, group opacity, clip paths, masks and
embedded SVG/PNG images; SVG filter effects and embedded JPEG/GIF/WebP
images return a `VizError::RenderError`. Text is only drawn when usvg has
fonts to shape it with, and `to_png()` currently provides none, so labels are
not rasterised; when an exported SVG contains text, a `tracing` warning says
so (it is not dropped silently).

**Provenance of the rasteriser.** The files under `src/raster/` other than
`encode.rs` and `text_probe.rs` are derived from the rendering half of
[resvg](https://github.com/linebender/resvg) 0.51.0 (`src/lib.rs`,
`src/render.rs`, `src/geom.rs`, `src/clip.rs`, `src/mask.rs`, `src/path.rs`
and `src/image.rs`; Copyright 2017-2023 the Resvg Authors). resvg is offered
under a choice of two licences; legalis-viz uses it under the Apache License,
Version 2.0, the licence of this crate. The derived files were modified (no
`png`-format feature of tiny-skia, PNG decoding through `oxiarc-png`, typed
errors instead of panics and skipped content), and each one names its
upstream source file and copyright line in its header.

## Usage

```rust
use legalis_viz::{DecisionTree, DependencyGraph, VizExporter};
use legalis_core::Statute;

// Create decision tree from statute
let statute = /* ... */;
let tree = DecisionTree::from_statute(&statute)?;

// Export to different formats
let mermaid = tree.to_mermaid();
let ascii = tree.to_ascii();

// Create dependency graph
let statutes = vec![/* ... */];
let graph = DependencyGraph::from_statutes(&statutes);
let dot = graph.to_graphviz();
```

## Mermaid Output Example

```mermaid
flowchart TD
    A[adult-rights] --> B{Age >= 18?}
    B -->|Yes| C[Grant: Full legal capacity]
    B -->|No| D[Not applicable]
```

## ASCII Output Example

```
adult-rights: Adult Rights
├── Condition: Age >= 18
│   ├── [Yes] → Grant: Full legal capacity
│   └── [No] → Not applicable
└── Discretion: Consider special circumstances
```

## CLI Integration

```bash
# Generate Mermaid diagram
legalis viz input.legalis --format mermaid

# Generate ASCII tree
legalis viz input.legalis --format ascii

# Generate GraphViz DOT
legalis viz input.legalis --format dot > output.dot
dot -Tpng output.dot -o diagram.png
```

## License

Apache-2.0
