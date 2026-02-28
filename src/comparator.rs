use anyhow::{Result, anyhow};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct ComparatorOutcome {
    pub equal: bool,
    pub detail: Option<String>,
}

impl ComparatorOutcome {
    fn equal() -> Self {
        Self {
            equal: true,
            detail: None,
        }
    }

    fn different(detail: impl Into<String>) -> Self {
        Self {
            equal: false,
            detail: Some(detail.into()),
        }
    }
}

pub fn is_registered(name: &str) -> bool {
    comparator_fn(name).is_some()
}

pub fn compare(name: &str, left: &Value, right: &Value) -> Result<ComparatorOutcome> {
    let comparator = comparator_fn(name).ok_or_else(|| anyhow!("unknown comparator '{name}'"))?;
    Ok(comparator(left, right))
}

pub fn registered_names() -> &'static [&'static str] {
    &["approx_2dp", "approx_3dp", "case_insensitive_string"]
}

type ComparatorFn = fn(&Value, &Value) -> ComparatorOutcome;

fn comparator_fn(name: &str) -> Option<ComparatorFn> {
    match name {
        "approx_2dp" => Some(approx_2dp),
        "approx_3dp" => Some(approx_3dp),
        "case_insensitive_string" => Some(case_insensitive_string),
        _ => None,
    }
}

fn approx_2dp(left: &Value, right: &Value) -> ComparatorOutcome {
    compare_approx(left, right, 2)
}

fn approx_3dp(left: &Value, right: &Value) -> ComparatorOutcome {
    compare_approx(left, right, 3)
}

fn compare_approx(left: &Value, right: &Value, decimals: u32) -> ComparatorOutcome {
    let (Some(l), Some(r)) = (left.as_f64(), right.as_f64()) else {
        return ComparatorOutcome::different(format!(
            "comparator expects numbers (left={} right={})",
            left, right
        ));
    };

    let factor = 10_f64.powi(decimals as i32);
    if (l * factor).round() == (r * factor).round() {
        ComparatorOutcome::equal()
    } else {
        ComparatorOutcome::different(format!(
            "approx_{decimals}dp differs (left={left} right={right})"
        ))
    }
}

fn case_insensitive_string(left: &Value, right: &Value) -> ComparatorOutcome {
    let (Some(l), Some(r)) = (left.as_str(), right.as_str()) else {
        return ComparatorOutcome::different(format!(
            "comparator expects strings (left={} right={})",
            left, right
        ));
    };

    if l.eq_ignore_ascii_case(r) {
        ComparatorOutcome::equal()
    } else {
        ComparatorOutcome::different(format!("string differs ignoring case (left={l} right={r})"))
    }
}
