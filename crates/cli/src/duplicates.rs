use std::io::Write;

use openlens_core::Index;

use crate::{CliError, Format};

pub(crate) fn run(
    index: &mut Index,
    collection: &str,
    writer: &mut impl Write,
    format: Format,
) -> Result<(), CliError> {
    let mut has_rows = false;
    let mut last_asset = String::new();
    index.visit_duplicate_occurrences(collection, |row| -> Result<(), CliError> {
        match format {
            Format::Human => {
                if last_asset != row.asset_id {
                    writeln!(
                        writer,
                        "Family {} ({} occurrences, earliest observed {})",
                        row.asset_id, row.occurrence_count, row.earliest_observed_at,
                    )?;
                    last_asset = row.asset_id;
                }
                writeln!(writer, "  {:?} [{}]", row.path, row.byte_hash)?;
            }
            Format::Json => {
                let separator = if has_rows { "," } else { "[" };
                writeln!(writer, "{separator}")?;
                write!(writer, "{}", serde_json::to_string(&row)?)?;
            }
            Format::Jsonl => writeln!(writer, "{}", serde_json::to_string(&row)?)?,
        }
        has_rows = true;
        Ok(())
    })?;
    match format {
        Format::Human if !has_rows => writeln!(writer, "No duplicate families in {collection}")?,
        Format::Json if has_rows => writeln!(writer, "\n]")?,
        Format::Json => writeln!(writer, "[]")?,
        _ => {}
    }
    Ok(())
}
