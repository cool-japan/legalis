//! Pins the exact text of the CLI's table style (UTF-8 full preset with
//! rounded corners), so a comfy-table upgrade cannot silently change what
//! users see. Covers CJK (double-width) text, multi-line cells, empty cells
//! and coloured cells.

use comfy_table::presets::UTF8_FULL;
use comfy_table::{Cell, Color, Table};
use insta::assert_snapshot;

fn cli_style_table() -> Table {
    let mut table = Table::new();
    table.load_style(UTF8_FULL.with_rounded_corners());
    table
}

#[test]
fn cli_table_style_renders_cjk_multiline_and_empty_cells() {
    let mut table = cli_style_table();
    table.set_header(vec![
        Cell::new("ID").fg(Color::Cyan),
        Cell::new("Title").fg(Color::Cyan),
        Cell::new("Jurisdiction"),
    ]);
    table.add_row(vec!["minpo-709", "不法行為による損害賠償", "JP"]);
    table.add_row(vec![
        "gdpr-art-6",
        "Lawfulness of processing\n(Art. 6)",
        "EU",
    ]);
    table.add_row(vec!["empty", "", ""]);
    assert_snapshot!(table.to_string());
}

#[test]
fn cli_table_style_renders_header_only_table() {
    let mut table = cli_style_table();
    table.set_header(vec!["Name", "Value"]);
    assert_snapshot!(table.to_string());
}
