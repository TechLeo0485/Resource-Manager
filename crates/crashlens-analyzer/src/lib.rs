//! Deterministic, explainable root cause analysis.
//!
//! Rules emit [`Evidence`] for or against a [`RootCause`] hypothesis, or
//! record that expected evidence is missing. Scores are evidence weights,
//! not probabilities; they map to a coarse [`Confidence`] level. See
//! `docs/DIAGNOSTIC_RULES.md`.
//!
//! This crate currently has the scoring model and the engine. It ships no
//! diagnostic rules yet (Phase 7), so every analysis is `Inconclusive`.

#![forbid(unsafe_code)]

use crashlens_core::classification::IncidentClass;
use crashlens_core::time::UtcMillis;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeSet;

pub const ANALYZER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Bumped whenever rules or weights change, so old results can be told apart.
pub const RULESET_VERSION: u32 = 0;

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub hypothesis: RootCause,
    pub polarity: Polarity,
    pub rule_id: String,
    pub weight: f64,
    pub description: String,
    pub observed_at: Option<UtcMillis>,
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

/// Data available to rules for one incident. The data accessors (metrics,
/// events, dumps in the analysis window) come in Phase 7.
#[derive(Debug, Clone)]
pub struct IncidentContext {
    pub incident_id: i64,
    pub classification: IncidentClass,
    pub window_start: UtcMillis,
    pub window_end: UtcMillis,
}

pub trait Rule: Send + Sync {
    fn id(&self) -> &'static str;
    fn evaluate(&self, ctx: &IncidentContext) -> Vec<Evidence>;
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

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    pub fn analyze(&self, ctx: &IncidentContext) -> AnalysisOutcome {
        let evidence: Vec<Evidence> = self.rules.iter().flat_map(|r| r.evaluate(ctx)).collect();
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
        }
    }

    fn ctx() -> IncidentContext {
        IncidentContext {
            incident_id: 1,
            classification: IncidentClass::UnexpectedRestart,
            window_start: UtcMillis(0),
            window_end: UtcMillis(1),
        }
    }

    struct Fixed(Vec<Evidence>);
    impl Rule for Fixed {
        fn id(&self) -> &'static str {
            "fixed"
        }
        fn evaluate(&self, _: &IncidentContext) -> Vec<Evidence> {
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
