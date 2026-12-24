use crate::matching::RankedModel;
use clap::ValueEnum;
use comfy_table::{presets::UTF8_FULL_CONDENSED, Cell, Table};
use serde::Serialize;

pub const ATTRIBUTION: &str = "Data by LLM Stats";

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum OutputFormat {
    Table,
    Json,
    Csv,
}

#[derive(Serialize)]
struct JsonOutput<'a> {
    category: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribution: Option<&'a str>,
    ranked: &'a [RankedModel],
    unranked: &'a [RankedModel],
}

fn render_json(
    category: &str,
    ranked: &[RankedModel],
    unranked: &[RankedModel],
    include_attribution: bool,
) -> Result<String, String> {
    let payload = JsonOutput {
        category,
        attribution: include_attribution.then_some(ATTRIBUTION),
        ranked,
        unranked,
    };
    serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())
}

fn write_csv<W: std::io::Write>(
    wtr: &mut csv::Writer<W>,
    ranked: &[RankedModel],
    unranked: &[RankedModel],
    attr: &str,
) -> Result<(), String> {
    wtr.write_record([
        "section",
        "provider",
        "id",
        "name",
        "context_length",
        "param_count",
        "rank",
        "llm_stats",
        "reasoning",
        "coding",
        "agents",
        "match_method",
        "confidence",
        "attribution",
    ])
    .map_err(|e| e.to_string())?;
    for (section, list) in [("ranked", ranked), ("unranked", unranked)] {
        for m in list {
            wtr.write_record([
                section,
                &m.provider,
                &m.id,
                &m.name,
                &m.context_length.map(|v| v.to_string()).unwrap_or_default(),
                &m.param_count.map(|v| v.to_string()).unwrap_or_default(),
                &m.category_rank.map(|v| v.to_string()).unwrap_or_default(),
                &m.general.map(|v| format!("{v:.1}")).unwrap_or_default(),
                &m.reasoning.map(|v| format!("{v:.1}")).unwrap_or_default(),
                &m.coding.map(|v| format!("{v:.1}")).unwrap_or_default(),
                &m.agents.map(|v| format!("{v:.1}")).unwrap_or_default(),
                m.match_method.as_deref().unwrap_or(""),
                &m.match_confidence
                    .map(|v| format!("{v:.2}"))
                    .unwrap_or_default(),
                attr,
            ])
            .map_err(|e| e.to_string())?;
        }
    }
    wtr.flush().map_err(|e| e.to_string())
}

pub fn print_results(
    format: OutputFormat,
    category: &str,
    ranked: &[RankedModel],
    unranked: &[RankedModel],
    include_attribution: bool,
) -> Result<(), String> {
    match format {
        OutputFormat::Json => {
            let s = render_json(category, ranked, unranked, include_attribution)?;
            println!("{s}");
        }
        OutputFormat::Csv => {
            let attr = if include_attribution { ATTRIBUTION } else { "" };
            let mut wtr = csv::Writer::from_writer(std::io::stdout());
            write_csv(&mut wtr, ranked, unranked, attr)?;
        }
        OutputFormat::Table => {
            print_table("Ranked", ranked);
            if !unranked.is_empty() {
                println!();
                print_table("Unranked", unranked);
            }
            if include_attribution {
                println!("\n{ATTRIBUTION}");
            }
        }
    }
    Ok(())
}

fn fmt_opt_f64(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.1}")).unwrap_or_else(|| "-".into())
}

fn format_params(v: Option<u64>) -> String {
    v.map(|n| {
        if n >= 1_000_000_000 {
            format!("{:.1}B", n as f64 / 1_000_000_000.0)
        } else if n >= 1_000_000 {
            let m = n as f64 / 1_000_000.0;
            if m.fract().abs() < f64::EPSILON {
                format!("{}M", m as u64)
            } else {
                format!("{:.1}M", m)
            }
        } else {
            n.to_string()
        }
    })
    .unwrap_or_else(|| "-".into())
}

fn print_table(title: &str, rows: &[RankedModel]) {
    println!("=== {title} ({}) ===", rows.len());
    if rows.is_empty() {
        println!("(none)");
        return;
    }
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED);
    table.set_header([
        "Provider",
        "Model ID",
        "Ctx",
        "Params",
        "Rank",
        "LLM Stats",
        "Reason",
        "Coding",
        "Agent",
        "Match",
    ]);
    for m in rows {
        table.add_row([
            Cell::new(&m.provider),
            Cell::new(&m.id),
            Cell::new(
                m.context_length
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".into()),
            ),
            Cell::new(format_params(m.param_count)),
            Cell::new(
                m.category_rank
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".into()),
            ),
            Cell::new(fmt_opt_f64(m.general)),
            Cell::new(fmt_opt_f64(m.reasoning)),
            Cell::new(fmt_opt_f64(m.coding)),
            Cell::new(fmt_opt_f64(m.agents)),
            Cell::new(match (&m.match_method, m.match_confidence) {
                (Some(meth), Some(c)) => format!("{meth} ({c:.2})"),
                _ => "-".into(),
            }),
        ]);
    }
    println!("{table}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matching::RankedModel;
    use serde_json::Value;

    fn ranked(name: &str) -> RankedModel {
        RankedModel {
            provider: "openrouter".into(),
            id: "test/free".into(),
            name: name.into(),
            context_length: Some(128),
            matched_stats_id: Some("test".into()),
            match_method: Some("exact".into()),
            match_confidence: Some(1.0),
            category_rank: Some(1),
            rating: Some(1.0),
            score: Some(0.5),
            general: Some(0.5),
            reasoning: None,
            coding: None,
            agents: None,
            param_count: None,
        }
    }

    #[test]
    fn test_format_params_formats_scales() {
        assert_eq!(format_params(None), "-");
        assert_eq!(format_params(Some(500_000_000)), "500M");
        assert_eq!(format_params(Some(70_000_000_000)), "70.0B");
    }

    #[test]
    fn json_includes_attribution_only_when_requested() {
        let rows = [ranked("model")];
        let with_attr = render_json("general", &rows, &[], true).unwrap();
        let value: Value = serde_json::from_str(&with_attr).unwrap();
        assert_eq!(
            value.get("attribution").and_then(Value::as_str),
            Some(ATTRIBUTION)
        );

        let without_attr = render_json("general", &rows, &[], false).unwrap();
        let value: Value = serde_json::from_str(&without_attr).unwrap();
        assert!(value.get("attribution").is_none());
    }

    #[test]
    fn csv_escapes_commas_and_quotes_in_name() {
        let name = "Acme, \"Quoted\"";
        let rows = [ranked(name)];
        let mut buf = Vec::new();
        {
            let mut wtr = csv::Writer::from_writer(&mut buf);
            write_csv(&mut wtr, &rows, &[], ATTRIBUTION).unwrap();
        }
        let csv_text = String::from_utf8(buf).unwrap();
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(true)
            .from_reader(csv_text.as_bytes());
        let records: Vec<_> = reader.records().collect::<Result<_, _>>().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].get(3), Some(name));
        assert!(csv_text.contains("\"Acme, \"\"Quoted\"\"\""));
    }
}
