//! The diagnostic rules of `docs/DIAGNOSTIC_RULES.md` (ruleset 1).
//!
//! Each rule looks at the [`IncidentContext`] and returns evidence. Rules
//! never guess: when the data a rule needs is not there, it adds `Missing`
//! evidence (which lowers confidence) instead of assuming a value.

use crate::bugcheck;
use crate::{weight, Evidence, IncidentContext, Polarity, RootCause, Rule};
use crashlens_core::classification::IncidentClass;
use crashlens_core::incident::{EventFact, MetricPoint, StorageHealth};

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;

const W: f64 = weight::WEAK;
const M: f64 = weight::MODERATE;
const S: f64 = weight::STRONG;

/// GPU temperature treated as "near the slowdown threshold". The vendor
/// threshold is not stored, so a conservative fixed value is used.
pub const GPU_HOT_C: f64 = 83.0;
pub const GPU_NORMAL_MAX_C: f64 = 75.0;
/// CPU temperature treated as "near TjMax" (TjMax is not known).
pub const CPU_HOT_C: f64 = 95.0;
pub const CPU_NORMAL_MAX_C: f64 = 80.0;
pub const HIGH_LOAD_PCT: f64 = 80.0;
pub const IDLE_LOAD_PCT: f64 = 20.0;

/// Every rule, in evaluation order. `R-COVERAGE` must stay last: it adds
/// missing evidence to the hypotheses the other rules raised.
pub fn standard_rules() -> Vec<Box<dyn Rule>> {
    vec![
        Box::new(Kp41),
        Box::new(BugCheck),
        Box::new(WheaFatal),
        Box::new(DumpModule),
        Box::new(Tdr),
        Box::new(GpuThermal),
        Box::new(CpuThermal),
        Box::new(WheaCorrected),
        Box::new(MemExhaust),
        Box::new(Storage),
        Box::new(DriverChange),
        Box::new(PowerLoad),
        Box::new(Recurrence),
        Box::new(AppOnly),
        Box::new(Coverage),
    ]
}

fn evidence(rule: &'static str, cause: RootCause, polarity: Polarity, w: f64, text: String) -> Evidence {
    Evidence {
        hypothesis: cause,
        polarity,
        rule_id: rule.to_owned(),
        weight: w,
        description: text,
        observed_at: None,
        source_table: None,
        source_row_id: None,
    }
}

fn from_event(mut e: Evidence, ev: &EventFact) -> Evidence {
    e.observed_at = Some(ev.time);
    e.source_table = Some("windows_events".to_owned());
    e.source_row_id = Some(ev.row_id);
    e
}

/// Crash-marker events of this incident: from an hour before the estimate
/// to shortly after the boot that reported it.
fn markers<'a>(ctx: &'a IncidentContext) -> impl Iterator<Item = &'a EventFact> {
    let from = ctx.occurred.0 - HOUR;
    let to = ctx.occurred_latest.unwrap_or(ctx.occurred).0 + 15 * MIN;
    ctx.events.iter().filter(move |e| e.time.0 >= from && e.time.0 <= to)
}

/// Events in the `span` before the incident.
fn before<'a>(ctx: &'a IncidentContext, span: i64) -> impl Iterator<Item = &'a EventFact> {
    let from = ctx.occurred.0 - span;
    let to = ctx.occurred.0;
    ctx.events.iter().filter(move |e| e.time.0 >= from && e.time.0 <= to)
}

fn window(points: &[MetricPoint], ctx: &IncidentContext, span: i64) -> Vec<f64> {
    let from = ctx.occurred.0 - span;
    points
        .iter()
        .filter(|p| p.ts.0 >= from && p.ts.0 <= ctx.occurred.0 && p.value.is_finite())
        .map(|p| p.value)
        .collect()
}

fn max(values: &[f64]) -> Option<f64> {
    values.iter().copied().reduce(f64::max)
}

/// The incident's bug check: from the incident row, else from a dump.
fn bugcheck_of(ctx: &IncidentContext) -> Option<u32> {
    ctx.bugcheck_code
        .filter(|c| *c != 0)
        .or_else(|| ctx.dumps.iter().find_map(|d| d.bugcheck_code).filter(|c| *c != 0))
}

// ---------------------------------------------------------------------------

/// Kernel-Power 41 interpretation. A KP41 alone can never get past
/// `Inconclusive` for PowerInstability (WEAK, minus missing evidence).
struct Kp41;
impl Rule for Kp41 {
    fn id(&self) -> &'static str {
        "R-KP41"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let Some(kp) = markers(ctx).find(|e| e.is("Microsoft-Windows-Kernel-Power", 41)) else {
            return Vec::new();
        };
        let id = self.id();
        if kp.field_u64("BugcheckCode").is_some_and(|c| c != 0) || bugcheck_of(ctx).is_some() {
            return Vec::new(); // R-BUGCHECK handles it.
        }
        let button = kp.field_u64("PowerButtonTimestamp").is_some_and(|v| v != 0)
            || kp
                .field("LongPowerButtonPressDetected")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        if button {
            // The user held the power button: a freeze, not a power fault.
            return Vec::new();
        }
        if kp.field_u64("SleepInProgress").is_some_and(|v| v != 0) {
            return vec![
                from_event(evidence(id, RootCause::DriverIncompatibility, Polarity::Supporting, W,
                    "The system was lost during a sleep transition (Kernel-Power 41, SleepInProgress)".into()), kp),
                from_event(evidence(id, RootCause::PowerInstability, Polarity::Supporting, W,
                    "The system was lost during a sleep transition (Kernel-Power 41, SleepInProgress)".into()), kp),
            ];
        }
        let mut out = vec![from_event(
            evidence(id, RootCause::PowerInstability, Polarity::Supporting, W,
                "Abrupt loss of power or hard reset: Kernel-Power 41 with no bug check and no power button press".into()),
            kp,
        )];
        let whea = ctx.events_around(HOUR, 15 * MIN).any(|e| e.provider.eq_ignore_ascii_case("Microsoft-Windows-WHEA-Logger"));
        if ctx.dumps.is_empty() && !whea {
            out.push(evidence(id, RootCause::PowerInstability, Polarity::Missing, W,
                "No crash dump and no WHEA record to tell a power fault from other causes".into()));
        }
        out
    }
}

struct BugCheck;
impl Rule for BugCheck {
    fn id(&self) -> &'static str {
        "R-BUGCHECK"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let Some(code) = bugcheck_of(ctx) else { return Vec::new() };
        bugcheck::hypotheses(code)
            .iter()
            .map(|(cause, w)| {
                let mut e = evidence(self.id(), *cause, Polarity::Supporting, *w,
                    format!("Bug check {}", bugcheck::describe(code)));
                e.observed_at = Some(ctx.occurred);
                e.source_table = Some("crash_incidents".into());
                e.source_row_id = Some(ctx.incident_id);
                e
            })
            .collect()
    }
}

/// Fatal hardware errors: WHEA 18/20, or bug check 0x124 (whose first
/// parameter is the WHEA error source type).
struct WheaFatal;
impl Rule for WheaFatal {
    fn id(&self) -> &'static str {
        "R-WHEA-FATAL"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let id = self.id();
        let mut out = Vec::new();
        for e in markers(ctx).filter(|e| e.provider.eq_ignore_ascii_case("Microsoft-Windows-WHEA-Logger")) {
            let (cause, text) = match e.event_id {
                18 => (RootCause::CpuInstability, "Fatal machine check reported by the processor (WHEA 18)"),
                20 if e.field_u64("ErrorSource") == Some(4) => (RootCause::MotherboardPcie, "Fatal PCI Express error (WHEA 20)"),
                20 => (RootCause::MotherboardPcie, "Fatal hardware error (WHEA 20)"),
                46 => (RootCause::RamInstability, "Memory error (WHEA 46)"),
                _ => continue,
            };
            out.push(from_event(evidence(id, cause, Polarity::Supporting, S, text.into()), e));
        }
        if out.is_empty() && bugcheck_of(ctx).map(bugcheck::normalize) == Some(bugcheck::WHEA_UNCORRECTABLE_ERROR) {
            let source = ctx
                .events
                .iter()
                .filter(|e| e.is("Microsoft-Windows-WER-SystemErrorReporting", 1001))
                .find_map(|e| e.field("param1").and_then(crate::detection::parse_wer_bugcheck))
                .and_then(|(_, params)| params)
                .and_then(|p| p.split(',').next().and_then(crashlens_core::incident::parse_u64));
            match source {
                Some(0) => out.push(evidence(id, RootCause::CpuInstability, Polarity::Supporting, S,
                    "Bug check 0x124 from a machine check exception (error source 0)".into())),
                Some(4) => out.push(evidence(id, RootCause::MotherboardPcie, Polarity::Supporting, S,
                    "Bug check 0x124 from a PCI Express error (error source 4)".into())),
                _ => {
                    out.push(evidence(id, RootCause::CpuInstability, Polarity::Supporting, M,
                        "Bug check 0x124 (uncorrectable hardware error)".into()));
                    out.push(evidence(id, RootCause::CpuInstability, Polarity::Missing, W,
                        "No WHEA record with the error source; the failing component is unknown".into()));
                }
            }
        }
        out
    }
}

const GRAPHICS_MODULES: &[&str] = &["nvlddmkm", "amdkmdag", "atikmdag", "atikmpag", "igdkmd64", "igdkmdn64", "igdkmdnd64"];
const STORAGE_MODULES: &[&str] = &["stornvme", "storahci", "storport", "iastora", "iastoravc", "iastorvd", "nvme", "secnvme", "rstvmd"];
const KERNEL_MODULES: &[&str] = &["ntoskrnl", "ntkrnlmp", "hal", "nt"];

fn module_base(module: &str) -> String {
    let m = module.trim().to_ascii_lowercase();
    m.strip_suffix(".sys").or_else(|| m.strip_suffix(".exe")).unwrap_or(&m).to_owned()
}

struct DumpModule;
impl Rule for DumpModule {
    fn id(&self) -> &'static str {
        "R-DUMP-MODULE"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let id = self.id();
        let analyzed: Vec<_> = ctx.dumps.iter().filter(|d| d.faulting_module.is_some()).collect();
        if analyzed.is_empty() {
            if ctx.classification == IncidentClass::BlueScreen {
                let text = if ctx.dumps.is_empty() {
                    "No crash dump was found for this blue screen"
                } else {
                    "The crash dump has not been analyzed (debugger not available or analysis not run)"
                };
                return vec![evidence(id, RootCause::DriverIncompatibility, Polarity::Missing, W, text.into())];
            }
            return Vec::new();
        }
        let mut out = Vec::new();
        for d in analyzed {
            let module = d.faulting_module.as_deref().unwrap_or_default();
            let base = module_base(module);
            let (cause, polarity, w) = if GRAPHICS_MODULES.contains(&base.as_str()) {
                (RootCause::GraphicsDriver, Polarity::Supporting, S)
            } else if STORAGE_MODULES.contains(&base.as_str()) {
                (RootCause::StorageController, Polarity::Supporting, S)
            } else if KERNEL_MODULES.contains(&base.as_str()) {
                (RootCause::DriverIncompatibility, Polarity::Contradicting, W)
            } else {
                (RootCause::DriverIncompatibility, Polarity::Supporting, S)
            };
            let mut e = evidence(id, cause, polarity, w, format!("The crash dump names {module} as the faulting module"));
            e.observed_at = Some(d.modified);
            e.source_table = Some("crash_dumps".into());
            e.source_row_id = Some(d.row_id);
            out.push(e);
        }
        out
    }
}

struct Tdr;
impl Rule for Tdr {
    fn id(&self) -> &'static str {
        "R-TDR"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let id = self.id();
        let recent: Vec<&EventFact> = before(ctx, DAY).filter(|e| e.is("Display", 4101)).collect();
        if let Some(last) = recent.last() {
            let (gw, iw) = if recent.len() >= 3 { (S, M) } else { (M, W) };
            let text = format!("{} display driver timeout(s) (Display 4101) in the 24 hours before", recent.len());
            return vec![
                from_event(evidence(id, RootCause::GraphicsDriver, Polarity::Supporting, gw, text.clone()), last),
                from_event(evidence(id, RootCause::GpuInstability, Polarity::Supporting, iw, text), last),
            ];
        }
        let has_history = ctx.events.iter().any(|e| e.time.0 <= ctx.occurred.0 - 25 * DAY);
        let any_month = before(ctx, 30 * DAY).any(|e| e.is("Display", 4101));
        if has_history && !any_month && ctx.classification.is_system_level() {
            return vec![evidence(id, RootCause::GraphicsDriver, Polarity::Contradicting, W,
                "No display driver timeouts in the 30 days before".into())];
        }
        Vec::new()
    }
}

struct GpuThermal;
impl Rule for GpuThermal {
    fn id(&self) -> &'static str {
        "R-GPU-THERMAL"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        if !ctx.classification.is_system_level() {
            return Vec::new();
        }
        let id = self.id();
        match max(&window(&ctx.metrics.gpu_temp_c, ctx, 10 * MIN)) {
            Some(t) if t >= GPU_HOT_C => vec![evidence(id, RootCause::GpuOverheating, Polarity::Supporting, M,
                format!("GPU temperature reached {t:.0} °C in the 10 minutes before"))],
            Some(t) if t <= GPU_NORMAL_MAX_C => vec![evidence(id, RootCause::GpuOverheating, Polarity::Contradicting, M,
                format!("GPU temperature stayed at or below {t:.0} °C in the 10 minutes before"))],
            Some(_) => Vec::new(),
            None => vec![evidence(id, RootCause::GpuOverheating, Polarity::Missing, W,
                "No GPU temperature readings before the incident".into())],
        }
    }
}

struct CpuThermal;
impl Rule for CpuThermal {
    fn id(&self) -> &'static str {
        "R-CPU-THERMAL"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        if !ctx.classification.is_system_level() {
            return Vec::new();
        }
        let id = self.id();
        match max(&window(&ctx.metrics.cpu_temp_c, ctx, 10 * MIN)) {
            Some(t) if t >= CPU_HOT_C => vec![evidence(id, RootCause::CpuOverheating, Polarity::Supporting, M,
                format!("CPU temperature reached {t:.0} °C in the 10 minutes before"))],
            Some(t) if t <= CPU_NORMAL_MAX_C => vec![evidence(id, RootCause::CpuOverheating, Polarity::Contradicting, M,
                format!("CPU temperature stayed at or below {t:.0} °C in the 10 minutes before"))],
            Some(_) => Vec::new(),
            None => vec![evidence(id, RootCause::CpuOverheating, Polarity::Missing, W,
                "No CPU temperature (needs a sensor driver; not collected by default)".into())],
        }
    }
}

struct WheaCorrected;
impl Rule for WheaCorrected {
    fn id(&self) -> &'static str {
        "R-WHEA-CORRECTED"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let id = self.id();
        let mut out = Vec::new();
        for (event_id, cause, what) in [
            (17, RootCause::MotherboardPcie, "corrected PCI Express errors (WHEA 17)"),
            (19, RootCause::CpuInstability, "corrected processor errors (WHEA 19)"),
            (47, RootCause::RamInstability, "corrected memory errors (WHEA 47)"),
        ] {
            let found: Vec<&EventFact> = before(ctx, 7 * DAY)
                .filter(|e| e.is("Microsoft-Windows-WHEA-Logger", event_id))
                .collect();
            if let Some(last) = found.last() {
                let w = if found.len() >= 10 { S } else { M };
                out.push(from_event(evidence(id, cause, Polarity::Supporting, w,
                    format!("{} {what} in the 7 days before", found.len())), last));
            }
        }
        out
    }
}

struct MemExhaust;
impl Rule for MemExhaust {
    fn id(&self) -> &'static str {
        "R-MEM-EXHAUST"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let id = self.id();
        let mut out = Vec::new();
        if let Some(e) = before(ctx, HOUR).find(|e| e.is("Microsoft-Windows-Resource-Exhaustion-Detector", 2004)) {
            out.push(from_event(evidence(id, RootCause::MemoryExhaustion, Polarity::Supporting, S,
                "Windows reported low virtual memory (Resource-Exhaustion 2004) in the hour before".into()), e));
        }
        let last10 = window(&ctx.metrics.commit_pct, ctx, 10 * MIN);
        let last5 = window(&ctx.metrics.commit_pct, ctx, 5 * MIN);
        match max(&last10) {
            Some(p) if p >= 95.0 => out.push(evidence(id, RootCause::MemoryExhaustion, Polarity::Supporting, M,
                format!("Commit charge reached {p:.0} % of the limit in the 10 minutes before"))),
            Some(_) => {
                if let Some(p) = max(&last5).filter(|p| *p < 70.0) {
                    out.push(evidence(id, RootCause::MemoryExhaustion, Polarity::Contradicting, M,
                        format!("Commit charge stayed below {p:.0} % of the limit in the 5 minutes before")));
                }
            }
            None if ctx.classification.is_system_level() => out.push(evidence(id, RootCause::MemoryExhaustion, Polarity::Missing, W,
                "No memory readings before the incident".into())),
            None => {}
        }
        out
    }
}

struct Storage;
impl Rule for Storage {
    fn id(&self) -> &'static str {
        "R-STORAGE"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let id = self.id();
        let mut out = Vec::new();
        let week: Vec<&EventFact> = before(ctx, 7 * DAY).collect();
        let media: Vec<&&EventFact> = week
            .iter()
            .filter(|e| {
                (e.provider.eq_ignore_ascii_case("disk") && matches!(e.event_id, 7 | 51 | 153))
                    || e.is("Microsoft-Windows-Ntfs", 55)
            })
            .collect();
        let resets: Vec<&&EventFact> = week
            .iter()
            .filter(|e| e.is("stornvme", 129) || e.is("storahci", 129) || e.is("stornvme", 11) || e.is("disk", 11))
            .collect();
        if let Some(last) = media.last() {
            out.push(from_event(evidence(id, RootCause::StorageFailure, Polarity::Supporting, M,
                format!("{} disk or file system error(s) in the 7 days before", media.len())), last));
        }
        if let Some(last) = resets.last() {
            out.push(from_event(evidence(id, RootCause::StorageController, Polarity::Supporting, M,
                format!("{} storage controller reset(s) or error(s) in the 7 days before", resets.len())), last));
        }
        match ctx.storage_health {
            StorageHealth::CriticalWarning => out.push(evidence(id, RootCause::StorageFailure, Polarity::Supporting, S,
                "A drive reported a SMART/NVMe critical warning".into())),
            StorageHealth::Healthy if media.is_empty() && resets.is_empty() => out.push(evidence(id,
                RootCause::StorageFailure, Polarity::Contradicting, W,
                "Drive health is good and there were no storage errors in the 7 days before".into())),
            StorageHealth::Unknown if !out.is_empty() => out.push(evidence(id, RootCause::StorageFailure, Polarity::Missing, W,
                "No drive health reading (not collected or blocked by the controller)".into())),
            _ => {}
        }
        out
    }
}

struct DriverChange;
impl Rule for DriverChange {
    fn id(&self) -> &'static str {
        "R-DRIVER-CHANGE"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let id = self.id();
        if !ctx.driver_inventory_available {
            if ctx.classification == IncidentClass::BlueScreen {
                return vec![evidence(id, RootCause::DriverIncompatibility, Polarity::Missing, W,
                    "No driver inventory from before the incident".into())];
            }
            return Vec::new();
        }
        let from = ctx.occurred.0 - 7 * DAY;
        let recent: Vec<_> = ctx
            .driver_changes
            .iter()
            .filter(|c| c.detected.0 >= from && c.detected.0 <= ctx.occurred.0)
            .collect();
        let Some(first) = recent.iter().min_by_key(|c| c.detected) else { return Vec::new() };
        let modules: Vec<String> = ctx.dumps.iter().filter_map(|d| d.faulting_module.as_deref()).map(module_base).collect();
        let matches_dump = recent.iter().any(|c| {
            let name = module_base(&c.device_name);
            modules.iter().any(|m| name.contains(m.as_str()))
        });
        let mut e = evidence(id, RootCause::DriverIncompatibility, Polarity::Supporting, if matches_dump { M } else { W },
            format!("{} driver change(s) in the 7 days before (first: {})", recent.len(), first.device_name));
        e.observed_at = Some(first.detected);
        e.source_table = Some("driver_changes".into());
        e.source_row_id = Some(first.row_id);
        let mut out = vec![e];
        if ctx.prior_incidents.iter().any(|p| p.occurred < first.detected && p.classification.is_system_level()) {
            out.push(evidence(id, RootCause::DriverIncompatibility, Polarity::Contradicting, M,
                "Similar incidents also happened before the driver change".into()));
        }
        out
    }
}

struct PowerLoad;
impl Rule for PowerLoad {
    fn id(&self) -> &'static str {
        "R-POWER-LOAD"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let id = self.id();
        if bugcheck_of(ctx).is_some() {
            if ctx.classification == IncidentClass::BlueScreen {
                return vec![evidence(id, RootCause::PowerInstability, Polarity::Contradicting, M,
                    "Windows recorded a bug check, so power was not simply lost".into())];
            }
            return Vec::new();
        }
        if ctx.classification != IncidentClass::UnexpectedShutdown {
            return Vec::new();
        }
        let cpu = max(&window(&ctx.metrics.cpu_usage_pct, ctx, 2 * MIN));
        let gpu = max(&window(&ctx.metrics.gpu_usage_pct, ctx, 2 * MIN));
        if cpu.is_none() && gpu.is_none() {
            return vec![evidence(id, RootCause::PowerInstability, Polarity::Missing, W,
                "No CPU or GPU load readings in the 2 minutes before".into())];
        }
        let peak = cpu.unwrap_or(0.0).max(gpu.unwrap_or(0.0));
        if peak >= HIGH_LOAD_PCT {
            let repeats = ctx
                .prior_incidents
                .iter()
                .filter(|p| p.classification == IncidentClass::UnexpectedShutdown)
                .count();
            let w = if repeats >= 2 { S } else { M };
            return vec![evidence(id, RootCause::PowerInstability, Polarity::Supporting, w,
                format!("Shut off under high load ({peak:.0} %) with no bug check and no power button press"))];
        }
        if peak <= IDLE_LOAD_PCT {
            return vec![evidence(id, RootCause::PowerInstability, Polarity::Contradicting, W,
                format!("The system was nearly idle ({peak:.0} %) when it shut off"))];
        }
        Vec::new()
    }
}

struct Recurrence;
impl Rule for Recurrence {
    fn id(&self) -> &'static str {
        "R-RECURRENCE"
    }
    fn evaluate(&self, ctx: &IncidentContext, _: &[Evidence]) -> Vec<Evidence> {
        let id = self.id();
        let mut out = Vec::new();
        if let Some(code) = bugcheck_of(ctx).map(bugcheck::normalize) {
            let same = ctx
                .prior_incidents
                .iter()
                .filter(|p| p.bugcheck_code.map(bugcheck::normalize) == Some(code))
                .count();
            if same >= 2 {
                if let Some((cause, _)) = bugcheck::hypotheses(code).first() {
                    out.push(evidence(id, *cause, Polarity::Supporting, M,
                        format!("The same bug check {} happened in {same} earlier incidents", bugcheck::describe(code))));
                }
            }
        }
        for d in ctx.dumps.iter().filter_map(|d| d.faulting_module.as_deref()) {
            let base = module_base(d);
            let same = ctx
                .prior_incidents
                .iter()
                .filter(|p| p.faulting_module.as_deref().map(module_base).as_deref() == Some(base.as_str()))
                .count();
            if same >= 2 && !KERNEL_MODULES.contains(&base.as_str()) {
                let cause = if GRAPHICS_MODULES.contains(&base.as_str()) {
                    RootCause::GraphicsDriver
                } else {
                    RootCause::DriverIncompatibility
                };
                out.push(evidence(id, cause, Polarity::Supporting, M,
                    format!("{d} was the faulting module in {same} earlier incidents")));
            }
        }
        out
    }
}

struct AppOnly;
impl Rule for AppOnly {
    fn id(&self) -> &'static str {
        "R-APP-ONLY"
    }
    fn evaluate(&self, ctx: &IncidentContext, so_far: &[Evidence]) -> Vec<Evidence> {
        if ctx.classification != IncidentClass::ApplicationCrash {
            return Vec::new();
        }
        let system_evidence = so_far.iter().any(|e| e.polarity == Polarity::Supporting);
        let app = ctx
            .events_around(10 * MIN, 10 * MIN)
            .find(|e| e.is("Application Error", 1000) || e.is("Application Hang", 1002));
        match app {
            Some(e) if !system_evidence => vec![from_event(evidence(self.id(), RootCause::Application, Polarity::Supporting, M,
                "An application failed and there is no system-level evidence".into()), e)],
            Some(_) => vec![evidence(self.id(), RootCause::Application, Polarity::Contradicting, M,
                "System-level evidence exists besides the application failure".into())],
            None => Vec::new(),
        }
    }
}

/// CrashLens was not running in the 10 minutes before: every hypothesis
/// lacks the metrics it could have had.
struct Coverage;
impl Rule for Coverage {
    fn id(&self) -> &'static str {
        "R-COVERAGE"
    }
    fn evaluate(&self, ctx: &IncidentContext, so_far: &[Evidence]) -> Vec<Evidence> {
        let covered = ctx
            .last_heartbeat_before
            .is_some_and(|hb| hb <= ctx.occurred && ctx.occurred.0 - hb.0 <= 10 * MIN);
        if covered {
            return Vec::new();
        }
        let mut causes: Vec<RootCause> = so_far
            .iter()
            .filter(|e| e.polarity == Polarity::Supporting)
            .map(|e| e.hypothesis)
            .collect();
        causes.sort();
        causes.dedup();
        causes
            .into_iter()
            .map(|c| evidence(self.id(), c, Polarity::Missing, W,
                "CrashLens was not running in the 10 minutes before the incident".into()))
            .collect()
    }
}

/// Recommended steps for a cause (read-only or user-driven; CrashLens
/// changes nothing itself).
pub fn recommendations(cause: RootCause) -> &'static [&'static str] {
    use RootCause as C;
    match cause {
        C::GraphicsDriver => &[
            "Note the current graphics driver version.",
            "Clean-install the current WHQL graphics driver, or roll back to the last stable one.",
            "Check whether the display driver timeouts follow specific applications or games.",
        ],
        C::GpuInstability | C::GpuOverheating => &[
            "Check GPU temperatures and fan operation under load.",
            "Reseat the graphics card and its power connectors.",
            "Test with factory clocks (remove GPU overclocks or undervolts).",
        ],
        C::RamInstability => &[
            "Run Windows Memory Diagnostic or MemTest86 (started by you).",
            "Disable XMP/EXPO memory profiles to test stability.",
            "Check for BIOS updates.",
        ],
        C::CpuInstability | C::CpuOverheating => &[
            "Check the CPU cooler mounting and thermal paste.",
            "Disable CPU overclocks or undervolts.",
            "Update the BIOS (processor microcode).",
        ],
        C::StorageFailure | C::StorageController => &[
            "Back up important data.",
            "Check drive health (SMART) in the drive vendor's tool.",
            "Update the storage controller driver (e.g. Intel RST) and the SSD firmware; check cables.",
        ],
        C::DriverIncompatibility => &[
            "Identify the driver from the crash dump.",
            "Update or roll back that driver.",
            "Review driver changes made shortly before the crashes began.",
        ],
        C::PowerInstability => &[
            "Note whether shutdowns happen under load.",
            "Check the power supply's capacity, age and cabling.",
            "Try another wall outlet or a UPS.",
        ],
        C::MotherboardPcie => &[
            "Update the BIOS.",
            "Reseat PCIe devices.",
            "Check the WHEA error source for the device involved.",
        ],
        C::MemoryExhaustion => &[
            "Find the process that used the most memory before the incident.",
            "Make sure the page file is enabled and large enough.",
        ],
        C::WindowsKernel => &[
            "Run `sfc /scannow` and `DISM /Online /Cleanup-Image /RestoreHealth` (started by you).",
            "Check the Windows Update history.",
        ],
        C::Application => &[
            "Update or reinstall the application that failed.",
            "Check the application's own logs.",
        ],
        C::Unknown => &[
            "Make sure Windows writes small memory dumps (System Properties > Startup and Recovery).",
            "Keep CrashLens running so the next incident has metrics before it.",
            "Check that dump creation works (no volmgr 161 events).",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Confidence, Engine};
    use crashlens_core::incident::{DumpFact, IncidentFacts, PriorIncident};
    use crashlens_core::time::UtcMillis;
    use std::collections::BTreeMap;

    const T: i64 = 1_800_000_000_000;

    fn ev(row: i64, provider: &str, id: u32, t: i64, data: &[(&str, &str)]) -> EventFact {
        EventFact {
            row_id: row,
            channel: "System".into(),
            provider: provider.into(),
            event_id: id,
            time: UtcMillis(t),
            data: data.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<BTreeMap<_, _>>(),
        }
    }

    fn facts(class: IncidentClass) -> IncidentFacts {
        let mut f = IncidentFacts::empty(1, class, UtcMillis(T));
        f.occurred_latest = Some(UtcMillis(T + 10 * MIN));
        f
    }

    fn kp41(data: &[(&str, &str)]) -> EventFact {
        ev(100, "Microsoft-Windows-Kernel-Power", 41, T + 10 * MIN, data)
    }

    fn run(f: &IncidentFacts) -> crate::AnalysisOutcome {
        Engine::standard().analyze(f)
    }

    fn rule_ids(out: &crate::AnalysisOutcome, polarity: Polarity) -> Vec<&str> {
        out.evidence.iter().filter(|e| e.polarity == polarity).map(|e| e.rule_id.as_str()).collect()
    }

    #[test]
    fn kp41_alone_is_inconclusive() {
        let mut f = facts(IncidentClass::UnexpectedShutdown);
        f.events.push(kp41(&[("BugcheckCode", "0"), ("PowerButtonTimestamp", "0")]));
        let out = run(&f);
        assert_eq!(out.primary.confidence, Confidence::Inconclusive);
        assert_eq!(out.primary.cause, RootCause::Unknown);
        let power = out.alternatives.iter().find(|s| s.cause == RootCause::PowerInstability).unwrap();
        assert!(power.net < crate::LOW_THRESHOLD);
    }

    #[test]
    fn kp41_with_power_button_adds_no_power_hypothesis() {
        let mut f = facts(IncidentClass::PotentialHardFreeze);
        f.events.push(kp41(&[("BugcheckCode", "0"), ("PowerButtonTimestamp", "1337")]));
        let out = run(&f);
        assert!(out.evidence.iter().all(|e| e.hypothesis != RootCause::PowerInstability));
    }

    #[test]
    fn kp41_during_sleep_points_weakly_at_drivers_and_power() {
        let mut f = facts(IncidentClass::UnexpectedShutdown);
        f.events.push(kp41(&[("BugcheckCode", "0"), ("SleepInProgress", "4")]));
        let out = run(&f);
        let causes: Vec<_> = out.evidence.iter().filter(|e| e.rule_id == "R-KP41").map(|e| e.hypothesis).collect();
        assert_eq!(causes, [RootCause::DriverIncompatibility, RootCause::PowerInstability]);
    }

    #[test]
    fn bugcheck_maps_to_hypotheses_and_contradicts_power_loss() {
        let mut f = facts(IncidentClass::BlueScreen);
        f.bugcheck_code = Some(0x1000_007E);
        let out = run(&f);
        assert!(out.evidence.iter().any(|e| e.rule_id == "R-BUGCHECK" && e.hypothesis == RootCause::DriverIncompatibility));
        assert!(out.evidence.iter().any(|e| e.rule_id == "R-POWER-LOAD" && e.polarity == Polarity::Contradicting));
    }

    #[test]
    fn whea_0x124_uses_the_error_source() {
        let mut f = facts(IncidentClass::BlueScreen);
        f.bugcheck_code = Some(0x124);
        f.events.push(ev(5, "Microsoft-Windows-WER-SystemErrorReporting", 1001, T + 11 * MIN,
            &[("param1", "0x00000124 (0x0000000000000000, 0xffff, 0x0, 0x0)")]));
        let out = run(&f);
        let e = out.evidence.iter().find(|e| e.rule_id == "R-WHEA-FATAL").unwrap();
        assert_eq!(e.hypothesis, RootCause::CpuInstability);
        assert_eq!(e.weight, S);
        // Without the WER record, the source is missing.
        f.events.clear();
        let out = run(&f);
        assert!(out.evidence.iter().any(|e| e.rule_id == "R-WHEA-FATAL" && e.polarity == Polarity::Missing));
    }

    #[test]
    fn graphics_dump_and_tdrs_reach_high_confidence() {
        let mut f = facts(IncidentClass::BlueScreen);
        f.bugcheck_code = Some(0x116);
        f.last_heartbeat_before = Some(UtcMillis(T - MIN));
        f.dumps.push(DumpFact {
            row_id: 9,
            file_name: "112026-1234-01.dmp".into(),
            modified: UtcMillis(T + 10 * MIN),
            faulting_module: Some("nvlddmkm.sys".into()),
            bugcheck_code: Some(0x116),
        });
        for i in 0..3 {
            f.events.push(ev(10 + i, "Display", 4101, T - (i + 1) * HOUR, &[]));
        }
        let out = run(&f);
        assert_eq!(out.primary.cause, RootCause::GraphicsDriver);
        assert_eq!(out.primary.confidence, Confidence::High);
        assert!(out.primary.independent_rules >= 2);
    }

    #[test]
    fn tdr_negative_case_needs_history() {
        let mut f = facts(IncidentClass::UnexpectedShutdown);
        assert!(Tdr.evaluate(&f, &[]).is_empty(), "no history: no claim either way");
        f.events.push(ev(1, "EventLog", 6005, T - 29 * DAY, &[]));
        let e = Tdr.evaluate(&f, &[]);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].polarity, Polarity::Contradicting);
    }

    #[test]
    fn thermal_rules_use_readings_or_report_missing() {
        let mut f = facts(IncidentClass::UnexpectedShutdown);
        assert_eq!(GpuThermal.evaluate(&f, &[])[0].polarity, Polarity::Missing);
        f.metrics.gpu_temp_c.push(MetricPoint { ts: UtcMillis(T - MIN), value: 88.0 });
        assert_eq!(GpuThermal.evaluate(&f, &[])[0].polarity, Polarity::Supporting);
        f.metrics.gpu_temp_c = vec![MetricPoint { ts: UtcMillis(T - MIN), value: 60.0 }];
        assert_eq!(GpuThermal.evaluate(&f, &[])[0].polarity, Polarity::Contradicting);
        // Readings outside the 10-minute window do not count.
        f.metrics.gpu_temp_c = vec![MetricPoint { ts: UtcMillis(T - 20 * MIN), value: 99.0 }];
        assert_eq!(GpuThermal.evaluate(&f, &[])[0].polarity, Polarity::Missing);
        assert_eq!(CpuThermal.evaluate(&f, &[])[0].polarity, Polarity::Missing);
    }

    #[test]
    fn corrected_whea_counts_scale_weight() {
        let mut f = facts(IncidentClass::UnexpectedShutdown);
        for i in 0..10 {
            f.events.push(ev(i, "Microsoft-Windows-WHEA-Logger", 19, T - (i + 1) * HOUR, &[]));
        }
        let e = WheaCorrected.evaluate(&f, &[]);
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].hypothesis, e[0].weight), (RootCause::CpuInstability, S));
        f.events.truncate(2);
        assert_eq!(WheaCorrected.evaluate(&f, &[])[0].weight, M);
    }

    #[test]
    fn memory_exhaustion_positive_and_negative() {
        let mut f = facts(IncidentClass::UnexpectedShutdown);
        f.metrics.commit_pct.push(MetricPoint { ts: UtcMillis(T - MIN), value: 97.0 });
        f.events.push(ev(1, "Microsoft-Windows-Resource-Exhaustion-Detector", 2004, T - 5 * MIN, &[]));
        let e = MemExhaust.evaluate(&f, &[]);
        assert_eq!(e.iter().map(|e| e.weight).sum::<f64>(), S + M);
        let mut g = facts(IncidentClass::UnexpectedShutdown);
        g.metrics.commit_pct.push(MetricPoint { ts: UtcMillis(T - MIN), value: 40.0 });
        assert_eq!(MemExhaust.evaluate(&g, &[])[0].polarity, Polarity::Contradicting);
    }

    #[test]
    fn storage_events_and_health() {
        let mut f = facts(IncidentClass::BlueScreen);
        f.events.push(ev(1, "disk", 153, T - HOUR, &[]));
        f.events.push(ev(2, "stornvme", 129, T - HOUR, &[]));
        let e = Storage.evaluate(&f, &[]);
        let causes: Vec<_> = e.iter().map(|e| (e.hypothesis, e.polarity)).collect();
        assert!(causes.contains(&(RootCause::StorageFailure, Polarity::Supporting)));
        assert!(causes.contains(&(RootCause::StorageController, Polarity::Supporting)));
        assert!(causes.contains(&(RootCause::StorageFailure, Polarity::Missing)));
        let mut g = facts(IncidentClass::BlueScreen);
        g.storage_health = StorageHealth::Healthy;
        assert_eq!(Storage.evaluate(&g, &[])[0].polarity, Polarity::Contradicting);
    }

    #[test]
    fn power_under_load_and_at_idle() {
        let mut f = facts(IncidentClass::UnexpectedShutdown);
        assert_eq!(PowerLoad.evaluate(&f, &[])[0].polarity, Polarity::Missing);
        f.metrics.cpu_usage_pct.push(MetricPoint { ts: UtcMillis(T - 30_000), value: 95.0 });
        assert_eq!(PowerLoad.evaluate(&f, &[])[0].weight, M);
        for i in 0..2 {
            f.prior_incidents.push(PriorIncident {
                incident_id: i,
                occurred: UtcMillis(T - DAY),
                classification: IncidentClass::UnexpectedShutdown,
                bugcheck_code: None,
                faulting_module: None,
            });
        }
        assert_eq!(PowerLoad.evaluate(&f, &[])[0].weight, S);
        f.metrics.cpu_usage_pct = vec![MetricPoint { ts: UtcMillis(T - 30_000), value: 3.0 }];
        assert_eq!(PowerLoad.evaluate(&f, &[])[0].polarity, Polarity::Contradicting);
    }

    #[test]
    fn recurrence_of_the_same_bugcheck() {
        let mut f = facts(IncidentClass::BlueScreen);
        f.bugcheck_code = Some(0x1A);
        for i in 0..2 {
            f.prior_incidents.push(PriorIncident {
                incident_id: i,
                occurred: UtcMillis(T - DAY),
                classification: IncidentClass::BlueScreen,
                bugcheck_code: Some(0x1A),
                faulting_module: None,
            });
        }
        let e = Recurrence.evaluate(&f, &[]);
        assert_eq!(e[0].hypothesis, RootCause::RamInstability);
    }

    #[test]
    fn app_only_applies_without_system_evidence() {
        let mut f = facts(IncidentClass::ApplicationCrash);
        f.events.push(ev(1, "Application Error", 1000, T, &[]));
        assert_eq!(AppOnly.evaluate(&f, &[])[0].polarity, Polarity::Supporting);
        let system = evidence("R-X", RootCause::GraphicsDriver, Polarity::Supporting, M, String::new());
        assert_eq!(AppOnly.evaluate(&f, &[system])[0].polarity, Polarity::Contradicting);
    }

    #[test]
    fn missing_coverage_lowers_every_raised_hypothesis() {
        let mut f = facts(IncidentClass::BlueScreen);
        f.bugcheck_code = Some(0x7A);
        let with_gap = run(&f);
        f.last_heartbeat_before = Some(UtcMillis(T - MIN));
        let covered = run(&f);
        let net = |o: &crate::AnalysisOutcome, c| {
            std::iter::once(&o.primary).chain(&o.alternatives).find(|s| s.cause == c).map(|s| s.net)
        };
        assert!(net(&with_gap, RootCause::StorageFailure) < net(&covered, RootCause::StorageFailure));
        assert!(rule_ids(&with_gap, Polarity::Missing).contains(&"R-COVERAGE"));
        assert!(!rule_ids(&covered, Polarity::Missing).contains(&"R-COVERAGE"));
    }

    #[test]
    fn analysis_is_deterministic() {
        let mut f = facts(IncidentClass::BlueScreen);
        f.bugcheck_code = Some(0x3B);
        f.events.push(ev(1, "Display", 4101, T - HOUR, &[]));
        let a = serde_json_like(&run(&f));
        let b = serde_json_like(&run(&f));
        assert_eq!(a, b);
    }

    fn serde_json_like(o: &crate::AnalysisOutcome) -> String {
        format!("{:?}", o)
    }

    #[test]
    fn every_cause_has_recommendations() {
        for c in [RootCause::Unknown, RootCause::GraphicsDriver, RootCause::PowerInstability, RootCause::Application] {
            assert!(!recommendations(c).is_empty());
        }
    }
}
