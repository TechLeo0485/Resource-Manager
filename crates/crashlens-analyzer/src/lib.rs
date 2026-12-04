//! Deterministic, explainable root cause analysis.
//!
//! Rules emit [`Evidence`] for or against a [`RootCause`] hypothesis, or
//! record that expected evidence is missing. Scores are evidence weights,
//! not probabilities; they map to a coarse [`Confidence`] level. See
//! `docs/DIAGNOSTIC_RULES.md`.
//!
//! * [`detection`] finds crashes and classifies boot ends from stored events.
//! * [`rules`] holds the rule set ([`Engine::standard`]).
//! * [`bugcheck`] names bug check codes and maps them to hypotheses.
//! * [`report`] renders an analysis as JSON, HTML or text, with redaction.

#![forbid(unsafe_code)]

pub mod bugcheck;
pub mod detection;
pub mod report;
pub mod rules;

use crashlens_core::classification::IncidentClass;
use crashlens_core::time::UtcMillis;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeSet;

pub const ANALYZER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Bumped whenever rules or weights change, so old results can be told apart.
pub const RULESET_VERSION: u32 = 1;

/// Standard evidence weights.
pub mod weight {
    pub const WEAK: f64 = 1.0;
    pub const MODERATE: f64 = 2.0;
    pub const STRONG: f64 = 4.0;
}

/// Each unit of missing evidence removes this fraction of its weight.
pub const MISSING_PENALTY_FACTOR: f64 = 0.5;

pub const HIGH_THRESHOLD: f64 = 6.0;
pub const MODERATE_THRESHOLD: f64 = 3.5;
pub const LOW_THRESHOLD: f64 = 1.5;
/// High confidence needs supporting evidence from this many independent rules.
pub const HIGH_MIN_INDEPENDENT_RULES: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootCause {
    CpuOverheating,
    CpuInstability,
    GpuOverheating,
    GpuInstability,
    GraphicsDriver,
    RamInstability,
    MemoryExhaustion,
    StorageFailure,
    StorageController,
    DriverIncompatibility,
    PowerInstability,
    MotherboardPcie,
    WindowsKernel,
    Application,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Inconclusive,
    Low,
    Moderate,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Polarity {
    Supporting,
    Contradicting,
    /// Evidence that would be expected or needed, but was not available.
    Missing,
}

impl RootCause {
    /// Stored in `analysis_results.primary_cause` and `analysis_evidence.hypothesis`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CpuOverheating => "cpu_overheating",
            Self::CpuInstability => "cpu_instability",
            Self::GpuOverheating => "gpu_overheating",
            Self::GpuInstability => "gpu_instability",
            Self::GraphicsDriver => "graphics_driver",
            Self::RamInstability => "ram_instability",
            Self::MemoryExhaustion => "memory_exhaustion",
            Self::StorageFailure => "storage_failure",
            Self::StorageController => "storage_controller",
            Self::DriverIncompatibility => "driver_incompatibility",
            Self::PowerInstability => "power_instability",
            Self::MotherboardPcie => "motherboard_pcie",
            Self::WindowsKernel => "windows_kernel",
            Self::Application => "application",
            Self::Unknown => "unknown",
        }
    }

    /// Human-readable name.
    pub fn label(self) -> &'static str {
        match self {
            Self::CpuOverheating => "CPU overheating",
            Self::CpuInstability => "CPU instability",
            Self::GpuOverheating => "GPU overheating",
            Self::GpuInstability => "GPU hardware instability",
            Self::GraphicsDriver => "Graphics driver",
            Self::RamInstability => "Memory (RAM) instability",
            Self::MemoryExhaustion => "Memory exhaustion",
            Self::StorageFailure => "Storage device failure",
            Self::StorageController => "Storage controller or driver",
            Self::DriverIncompatibility => "Faulty or incompatible driver",
            Self::PowerInstability => "Power delivery instability",
            Self::MotherboardPcie => "Motherboard or PCIe device",
            Self::WindowsKernel => "Windows system files",
            Self::Application => "Application",
            Self::Unknown => "Unknown (inconclusive)",
        }
    }
}

impl Confidence {
    /// Matches the CHECK constraint on `analysis_results.confidence`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inconclusive => "inconclusive",
            Self::Low => "low",
            Self::Moderate => "moderate",
            Self::High => "high",
        }
    }
}

impl Polarity {
    /// Matches the CHECK constraint on `analysis_evidence.polarity`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supporting => "supporting",
            Self::Contradicting => "contradicting",
            Self::Missing => "missing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub hypothesis: RootCause,
    pub polarity: Polarity,
    pub rule_id: String,
    pub weight: f64,
    pub description: String,
    pub observed_at: Option<UtcMillis>,
    /// The stored row the evidence comes from, if any.
    #[serde(default)]
    pub source_table: Option<String>,
    #[serde(default)]
    pub source_row_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HypothesisScore {
    pub cause: RootCause,
    pub supporting: f64,
    pub contradicting: f64,
    pub missing: f64,
    pub net: f64,
    pub independent_rules: usize,
    pub confidence: Confidence,
}

impl HypothesisScore {
    fn inconclusive() -> Self {
        Self {
            cause: RootCause::Unknown,
            supporting: 0.0,
            contradicting: 0.0,
            missing: 0.0,
            net: 0.0,
            independent_rules: 0,
            confidence: Confidence::Inconclusive,
        }
    }
}

pub fn confidence_for(net: f64, independent_rules: usize) -> Confidence {
    if net >= HIGH_THRESHOLD && independent_rules >= HIGH_MIN_INDEPENDENT_RULES {
        Confidence::High
    } else if net >= MODERATE_THRESHOLD {
        Confidence::Moderate
    } else if net >= LOW_THRESHOLD {
        Confidence::Low
    } else {
        Confidence::Inconclusive
    }
}

/// Scores one hypothesis from all collected evidence.
pub fn score_hypothesis(cause: RootCause, evidence: &[Evidence]) -> HypothesisScore {
    let mut score = HypothesisScore {
        cause,
        ..HypothesisScore::inconclusive()
    };
    let mut rules = BTreeSet::new();
    for e in evidence.iter().filter(|e| e.hypothesis == cause) {
        // Negative and NaN weights are treated as zero.
        let w = if e.weight.is_finite() { e.weight.max(0.0) } else { 0.0 };
        match e.polarity {
            Polarity::Supporting => {
                score.supporting += w;
                rules.insert(e.rule_id.as_str());
            }
            Polarity::Contradicting => score.contradicting += w,
            Polarity::Missing => score.missing += w,
        }
    }
    score.independent_rules = rules.len();
    score.net = score.supporting - score.contradicting - MISSING_PENALTY_FACTOR * score.missing;
    score.confidence = confidence_for(score.net, score.independent_rules);
    score
}

/// Data available to rules for one incident (loaded by the storage crate).
pub type IncidentContext = crashlens_core::incident::IncidentFacts;

pub trait Rule: Send + Sync {
    fn id(&self) -> &'static str;
    /// Evidence for this incident. `so_far` is what earlier rules found.
    fn evaluate(&self, ctx: &IncidentContext, so_far: &[Evidence]) -> Vec<Evidence>;
}

#[derive(Debug, Clone, Serialize)]
pub struct AnalysisOutcome {
    pub incident_id: i64,
    pub classification: IncidentClass,
    pub primary: HypothesisScore,
    pub alternatives: Vec<HypothesisScore>,
    pub evidence: Vec<Evidence>,
    pub analyzer_version: &'static str,
    pub ruleset_version: u32,
}

#[derive(Default)]
pub struct Engine {
    rules: Vec<Box<dyn Rule>>,
}

impl Engine {
    pub fn new(rules: Vec<Box<dyn Rule>>) -> Self {
        Self { rules }
    }

    /// The engine with every rule of the current ruleset.
    pub fn standard() -> Self {
        Self::new(rules::standard_rules())
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    pub fn analyze(&self, ctx: &IncidentContext) -> AnalysisOutcome {
        let mut evidence: Vec<Evidence> = Vec::new();
        for rule in &self.rules {
            let found = rule.evaluate(ctx, &evidence);
            evidence.extend(found);
        }
        let causes: BTreeSet<RootCause> = evidence
            .iter()
            .map(|e| e.hypothesis)
            .filter(|c| *c != RootCause::Unknown)
            .collect();
        let mut scores: Vec<HypothesisScore> = causes
            .into_iter()
            .map(|c| score_hypothesis(c, &evidence))
            .collect();
        scores.sort_by(|a, b| {
            b.confidence
                .cmp(&a.confidence)
                .then_with(|| b.net.partial_cmp(&a.net).unwrap_or(Ordering::Equal))
        });

        let primary = match scores.first() {
            Some(top) if top.confidence > Confidence::Inconclusive => top.clone(),
            _ => HypothesisScore::inconclusive(),
        };
        let alternatives = scores
            .into_iter()
            .filter(|s| s.cause != primary.cause)
            .collect();

        AnalysisOutcome {
            incident_id: ctx.incident_id,
            classification: ctx.classification,
            primary,
            alternatives,
            evidence,
            analyzer_version: ANALYZER_VERSION,
            ruleset_version: RULESET_VERSION,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(cause: RootCause, polarity: Polarity, rule: &str, w: f64) -> Evidence {
        Evidence {
            hypothesis: cause,
            polarity,
            rule_id: rule.to_owned(),
            weight: w,
            description: String::new(),
            observed_at: None,
            source_table: None,
            source_row_id: None,
        }
    }

    fn ctx() -> IncidentContext {
        IncidentContext::empty(1, IncidentClass::UnexpectedRestart, UtcMillis(0))
    }

    struct Fixed(Vec<Evidence>);
    impl Rule for Fixed {
        fn id(&self) -> &'static str {
            "fixed"
        }
        fn evaluate(&self, _: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
            self.0.clone()
        }
    }

    #[test]
    fn engine_without_rules_is_inconclusive() {
        let out = Engine::default().analyze(&ctx());
        assert_eq!(out.primary.cause, RootCause::Unknown);
        assert_eq!(out.primary.confidence, Confidence::Inconclusive);
        assert!(out.alternatives.is_empty());
    }

    #[test]
    fn single_weak_indicator_is_inconclusive() {
        // e.g. an unexpected-shutdown event alone must not implicate the PSU.
        let e = vec![ev(RootCause::PowerInstability, Polarity::Supporting, "kp41", weight::WEAK)];
        let s = score_hypothesis(RootCause::PowerInstability, &e);
        assert_eq!(s.confidence, Confidence::Inconclusive);
    }

    #[test]
    fn single_rule_cannot_reach_high() {
        let e = vec![
            ev(RootCause::GraphicsDriver, Polarity::Supporting, "a", weight::STRONG),
            ev(RootCause::GraphicsDriver, Polarity::Supporting, "a", weight::STRONG),
        ];
        assert_eq!(score_hypothesis(RootCause::GraphicsDriver, &e).confidence, Confidence::Moderate);
    }

    #[test]
    fn independent_rules_can_reach_high() {
        let e = vec![
            ev(RootCause::GraphicsDriver, Polarity::Supporting, "a", weight::STRONG),
            ev(RootCause::GraphicsDriver, Polarity::Supporting, "b", weight::STRONG),
        ];
        assert_eq!(score_hypothesis(RootCause::GraphicsDriver, &e).confidence, Confidence::High);
    }

    #[test]
    fn missing_evidence_reduces_confidence() {
        let base = vec![ev(RootCause::StorageFailure, Polarity::Supporting, "a", weight::STRONG)];
        assert_eq!(score_hypothesis(RootCause::StorageFailure, &base).confidence, Confidence::Moderate);
        let mut with_missing = base;
        with_missing.push(ev(RootCause::StorageFailure, Polarity::Missing, "smart", weight::MODERATE));
        assert_eq!(
            score_hypothesis(RootCause::StorageFailure, &with_missing).confidence,
            Confidence::Low
        );
    }

    #[test]
    fn contradicting_evidence_reduces_confidence() {
        let e = vec![
            ev(RootCause::CpuOverheating, Polarity::Supporting, "a", weight::STRONG),
            ev(RootCause::CpuOverheating, Polarity::Contradicting, "b", weight::STRONG),
        ];
        assert_eq!(score_hypothesis(RootCause::CpuOverheating, &e).confidence, Confidence::Inconclusive);
    }

    #[test]
    fn invalid_weights_are_ignored() {
        let e = vec![
            ev(RootCause::RamInstability, Polarity::Supporting, "a", f64::NAN),
            ev(RootCause::RamInstability, Polarity::Supporting, "b", -10.0),
        ];
        let s = score_hypothesis(RootCause::RamInstability, &e);
        assert_eq!(s.supporting, 0.0);
        assert_eq!(s.confidence, Confidence::Inconclusive);
    }

    #[test]
    fn engine_ranks_hypotheses_and_keeps_alternatives() {
        let rule = Fixed(vec![
            ev(RootCause::GraphicsDriver, Polarity::Supporting, "a", weight::STRONG),
            ev(RootCause::GpuOverheating, Polarity::Supporting, "b", weight::MODERATE),
        ]);
        let out = Engine::new(vec![Box::new(rule)]).analyze(&ctx());
        assert_eq!(out.primary.cause, RootCause::GraphicsDriver);
        assert_eq!(out.alternatives.len(), 1);
        assert_eq!(out.alternatives[0].cause, RootCause::GpuOverheating);
        assert_eq!(out.evidence.len(), 2);
    }
}
