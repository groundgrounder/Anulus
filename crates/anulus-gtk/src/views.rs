use crate::window::Window;
use std::rc::Rc;

pub use crate::stats::format_grouped;

pub fn settings(window: &Rc<Window>) {
    crate::settings::open(window);
}

pub fn stats(window: &Rc<Window>) {
    window.open_stats_section(crate::stats::StatsSection::Overview);
}

#[cfg(test)]
pub(crate) fn test_export_stats(
    state: &crate::worker::Backend,
    mut report: anulus_core::StatsReport,
) -> crate::worker::Outcome<(String, String, String)> {
    use anulus_core::stats::{export_csv, export_json, export_markdown};
    state.scrub_stats(&mut report);
    let json = export_json(&report).map_err(|error| state.error(error))?;
    let csv = export_csv(&report).map_err(|error| state.error(error))?;
    let md = export_markdown(&report);
    Ok((json, csv, md))
}
