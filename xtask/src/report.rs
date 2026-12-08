//! Target table printing, shared by footprint and (later) perf.

pub enum Status {
    Pass,
    Fail,
    /// Not measurable yet in this phase.
    Pending,
}

pub struct Row {
    pub metric: &'static str,
    pub target: String,
    pub actual: String,
    pub status: Status,
}

impl Row {
    /// Lower is better.
    pub fn max(metric: &'static str, target: f64, actual: f64, unit: &str) -> Self {
        Row {
            metric,
            target: format!("≤ {} {unit}", fmt_num(target)),
            actual: format!("{} {unit}", fmt_num(actual)),
            status: if actual <= target {
                Status::Pass
            } else {
                Status::Fail
            },
        }
    }

    /// Shown for context only; never fails.
    pub fn info(metric: &'static str, actual: String) -> Self {
        Row {
            metric,
            target: "info".into(),
            actual,
            status: Status::Pending,
        }
    }

    pub fn pending(metric: &'static str, target: &str) -> Self {
        Row {
            metric,
            target: target.into(),
            actual: "—".into(),
            status: Status::Pending,
        }
    }
}

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}

pub fn print(title: &str, rows: &[Row]) {
    println!("\n{title}");
    println!("{:<28} {:>12} {:>12}  status", "metric", "target", "actual");
    for r in rows {
        let status = match r.status {
            Status::Pass => "✅",
            Status::Fail => "❌",
            Status::Pending => "…",
        };
        println!(
            "{:<28} {:>12} {:>12}  {status}",
            r.metric, r.target, r.actual
        );
    }
}

pub fn all_pass(rows: &[Row]) -> bool {
    rows.iter().all(|r| !matches!(r.status, Status::Fail))
}
