use super::{LocalUsageMetrics, LocalUsageReport};
use std::io::{self, Write};

const HEADER: &str = "coverage,start_date,end_date,profile,group_by,key,attributed,request_count,successful_requests,failed_requests,incomplete_requests,input_tokens_total,input_tokens_uncached,cache_read_input_tokens,cache_write_input_tokens,output_tokens,total_tokens";

impl LocalUsageReport {
    pub(crate) fn print_csv(&self) -> io::Result<()> {
        self.write_csv(&mut io::stdout().lock())?;
        if let Some(message) = &self.message {
            eprintln!("{message}");
        }
        Ok(())
    }

    fn write_csv(&self, out: &mut impl Write) -> io::Result<()> {
        // Explicit CRLF and quoting keep the output interoperable with CSV readers.
        write!(out, "{HEADER}\r\n")?;
        if let Some(grouped) = &self.grouped {
            for (key, metrics) in grouped.rows() {
                self.write_csv_row(out, grouped.dimension(), key, metrics)?;
            }
        } else {
            for day in &self.daily {
                self.write_csv_row(out, "date", Some(&day.date), &day.metrics)?;
            }
        }
        Ok(())
    }

    fn write_csv_row(
        &self,
        out: &mut impl Write,
        dimension: &str,
        key: Option<&str>,
        metrics: &LocalUsageMetrics,
    ) -> io::Result<()> {
        write!(
            out,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\r\n",
            self.coverage,
            self.start_date,
            self.end_date,
            csv_label(self.profile.as_deref()),
            dimension,
            csv_label(key),
            key.is_some(),
            metrics.request_count,
            metrics.successful_requests,
            metrics.failed_requests,
            metrics.incomplete_requests,
            number(metrics.input_tokens_total),
            number(metrics.input_tokens_uncached),
            number(metrics.cache_read_input_tokens),
            number(metrics.cache_write_input_tokens),
            number(metrics.output_tokens),
            number(metrics.total_tokens),
        )
    }
}

fn number(value: Option<u64>) -> String {
    value.map_or_else(String::new, |value| value.to_string())
}

fn csv_label(value: Option<&str>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    // Spreadsheet apps can evaluate formulas from quoted CSV cells. Prefix an
    // apostrophe as text protection, including when a formula follows whitespace.
    let first = value.trim_start_matches(' ').chars().next();
    let protected = first.is_some_and(|ch| {
        ch.is_whitespace()
            || matches!(ch, '=' | '+' | '-' | '@' | '＝' | '＋' | '－' | '＠')
            || ch.is_control()
            || ch == '\u{feff}'
    });
    let text_marker = if protected { "'" } else { "" };
    format!("\"{text_marker}{}\"", value.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_do_not_inject_spreadsheet_formulas_or_csv_cells() {
        for value in [
            "=1+1",
            "  +7",
            "-2",
            "@SUM(A1)",
            "\t=1",
            "＝1",
            "\u{feff}=1",
        ] {
            assert!(csv_label(Some(value)).starts_with("\"'"), "{value:?}");
        }
        assert_eq!(csv_label(Some("a,b\"c")), "\"a,b\"\"c\"");
        assert_eq!(csv_label(Some("app")), "\"app\"");
        assert_eq!(csv_label(None), "");
    }
}
