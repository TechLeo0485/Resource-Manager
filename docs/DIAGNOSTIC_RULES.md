# Diagnostic rules

**Status:** the scoring model is verified in CI. **Ruleset 1** (all 15
rules below plus `R-KP41`) is written in
`crates/crashlens-analyzer/src/rules.rs`, with tests per rule, but has
**not been compiled or run yet** (iteration 11). `RULESET_VERSION` is
stored with every analysis; changing a rule's behavior means increasing
it, and incidents are then re-analyzed.

## Thresholds used by ruleset 1

| Constant | Value | Used by |
|---|---|---|
| `GPU_HOT_C` | 83 °C (NVIDIA slowdown is typically ~88 °C; 5 °C margin) | R-GPU-THERMAL supporting |
| `GPU_NORMAL_MAX_C` | 75 °C | R-GPU-THERMAL contradicting |
| `CPU_HOT_C` | 95 °C | R-CPU-THERMAL supporting (only with a CPU sensor, usually none) |
| `CPU_NORMAL_MAX_C` | 80 °C | R-CPU-THERMAL contradicting |
| `HIGH_LOAD_PCT` | 80 % | R-POWER-LOAD "under load" |
| `IDLE_LOAD_PCT` | 20 % | R-POWER-LOAD "at idle" |

Graphics modules recognized by R-DUMP-MODULE: `nvlddmkm`, `amdkmdag`,
`atikmdag`, `atikmpag`, `igdkmd64`, `igdkmdn64`, `igdkmdnd64`. Storage:
`stornvme`, `storahci`, `storport`, `iastora`, `iastoravc`, `iastorvd`,
`nvme`, `secnvme`, `rstvmd`.

Automatic analysis runs in the service 10 minutes after an incident is
detected (so events written during the next boot are included), and is
postponed while system CPU is above `analysis.defer_when_cpu_above_pct`.

## Principles

1. **Deterministic and explainable.** The same inputs always give the same
   output, and every point of score comes from a named rule and a
   referenced row.
2. **Scores are evidence weights, not probabilities.** The UI shows the
   confidence level and the evidence, never a percentage.
3. **Missing evidence lowers confidence.** If a rule's data is unavailable
   (no dump, no temperature sensor, the service was not running), it adds a
   `Missing` item.
4. **Independent corroboration.** `High` confidence needs supporting
   evidence from at least two independent rules.
5. **Inconclusive is a valid answer.** If no hypothesis reaches `Low`, the
   result is `Unknown / Inconclusive`, and the report lists what would help.
6. **Kernel-Power 41 is a symptom, not a cause.** It only says the system
   did not shut down cleanly.

## Scoring model

| Weight | Value |
|---|---|
| WEAK | 1.0 |
| MODERATE | 2.0 |
| STRONG | 4.0 |

`net = Σ supporting − Σ contradicting − 0.5 × Σ missing`

| Confidence | Condition |
|---|---|
| High | net ≥ 6.0 **and** ≥ 2 independent supporting rules |
| Moderate | net ≥ 3.5 |
| Low | net ≥ 1.5 |
| Inconclusive | otherwise |

Hypotheses are ranked by confidence, then net score. The primary result is
the top hypothesis at `Low` or above; the rest are listed as alternatives.

## Kernel-Power 41 interpretation

The EventData fields decide what a KP41 contributes:

| KP41 fields | Interpretation | Contribution |
|---|---|---|
| `BugcheckCode ≠ 0` | A bug check happened | Hand off to the bug check rule; KP41 itself adds nothing |
| `BugcheckCode = 0`, `PowerButtonTimestamp ≠ 0` or `LongPowerButtonPressDetected = true` | User held the power button | Incident class `potential_hard_freeze`; no power hypothesis |
| `BugcheckCode = 0`, `SleepInProgress ≠ 0` | Lost during a sleep transition | DriverIncompatibility WEAK; PowerInstability WEAK |
| `BugcheckCode = 0`, no button press, no dump | Abrupt loss of power or hard reset | PowerInstability WEAK, plus Missing (no dump, no WHEA) |

A KP41 alone can therefore never get past `Inconclusive` for
PowerInstability (WEAK = 1.0 < 1.5).

## Bug check mapping (rule `R-BUGCHECK`)

| Code | Name | Hypotheses (weight) |
|---|---|---|
| 0x0A | IRQL_NOT_LESS_OR_EQUAL | DriverIncompatibility (M), RamInstability (W) |
| 0x19 | BAD_POOL_HEADER | DriverIncompatibility (M), RamInstability (W) |
| 0x1A | MEMORY_MANAGEMENT | RamInstability (M), DriverIncompatibility (W) |
| 0x1E | KMODE_EXCEPTION_NOT_HANDLED | DriverIncompatibility (M) |
| 0x3B | SYSTEM_SERVICE_EXCEPTION | DriverIncompatibility (M), GraphicsDriver (W) |
| 0x50 | PAGE_FAULT_IN_NONPAGED_AREA | DriverIncompatibility (M), RamInstability (W) |
| 0x7A | KERNEL_DATA_INPAGE_ERROR | StorageFailure (M), StorageController (M) |
| 0x7E | SYSTEM_THREAD_EXCEPTION_NOT_HANDLED | DriverIncompatibility (M) |
| 0x9F | DRIVER_POWER_STATE_FAILURE | DriverIncompatibility (M) |
| 0xD1 | DRIVER_IRQL_NOT_LESS_OR_EQUAL | DriverIncompatibility (M) |
| 0xEF | CRITICAL_PROCESS_DIED | WindowsKernel (W), StorageFailure (W) |
| 0xF4 | CRITICAL_OBJECT_TERMINATION | StorageFailure (M) |
| 0x101 | CLOCK_WATCHDOG_TIMEOUT | CpuInstability (M) |
| 0x116 | VIDEO_TDR_FAILURE | GraphicsDriver (M), GpuInstability (M) |
| 0x119 | VIDEO_SCHEDULER_INTERNAL_ERROR | GraphicsDriver (M) |
| 0x124 | WHEA_UNCORRECTABLE_ERROR | → `R-WHEA-FATAL` decides the component |
| 0x133 | DPC_WATCHDOG_VIOLATION | DriverIncompatibility (M), StorageController (W) |
| 0x139 | KERNEL_SECURITY_CHECK_FAILURE | DriverIncompatibility (M), RamInstability (W) |
| 0x154 | UNEXPECTED_STORE_EXCEPTION | StorageFailure (M) |

Bug check variants with the `0x1000_0000` flag map like their base code.

## Rule catalog

| Rule | Hypothesis | Supporting | Contradicting | Missing |
|---|---|---|---|---|
| R-DUMP-MODULE | GraphicsDriver / DriverIncompatibility / StorageController | Dump faulting module is a known driver (e.g. `nvlddmkm.sys`, `amdkmdag.sys`, `stornvme.sys`) (S) | Faulting module is `ntoskrnl` with no third-party frame (W against driver) | No dump, or cdb not installed |
| R-TDR | GraphicsDriver, GpuInstability | Display 4101 within 24 h before (M); ≥ 3 within 24 h (S) | No TDRs in the 30 days before | — |
| R-GPU-THERMAL | GpuOverheating | GPU temp ≥ vendor slowdown threshold − 5 °C in the last 10 min (M) | Temps available and ≤ 75 °C (M) | No GPU temperature |
| R-CPU-THERMAL | CpuOverheating | Temp ≥ TjMax − 5 °C or thermal throttling in the last 10 min (M) | Temps available and normal (M) | No CPU temperature (default) |
| R-WHEA-CORRECTED | CpuInstability / RamInstability / MotherboardPcie | WHEA 17/19/47 in the 7 days before, by error source (M; ≥ 10 → S) | — | — |
| R-WHEA-FATAL | as reported (processor, memory, PCIe) | WHEA 18/20 or bug check 0x124 with error source (S) | — | WHEA record without error-source detail |
| R-MEM-EXHAUST | MemoryExhaustion | Commit ≥ 95 % of limit (M); Resource-Exhaustion 2004 (S) | Commit < 70 % in the last 5 min (M) | No memory metrics before the incident |
| R-STORAGE | StorageFailure / StorageController | disk 7/51/153, Ntfs 55 (M); stornvme/storahci 129 resets (M); SMART critical warning (S) | SMART healthy and no storage events in 7 days (W) | SMART blocked by controller |
| R-DRIVER-CHANGE | DriverIncompatibility | Display/storage/chipset driver changed ≤ 7 days before the first incident of a new cluster (W; M if it matches the dump module) | Incidents also before the change (M) | No driver inventory yet |
| R-POWER-LOAD | PowerInstability | Unexpected shutdown, no bug check, no button press, during high combined CPU+GPU load (M); repeats under load (S) | Happened at idle (W); bug check present (M) | No metrics in the last 2 min |
| R-RECURRENCE | same as previous incidents | Same bug check or module in ≥ 2 earlier incidents (M) | — | — |
| R-APP-ONLY | Application | Application 1000/1002 with no system-level evidence (applies only to `application_crash` incidents) (M) | Any system-level evidence | — |
| R-COVERAGE | all | — | — | Service not running in the 10 min before (adds Missing to every hypothesis) |

S = STRONG, M = MODERATE, W = WEAK.

## Recommended steps (by cause)

| Cause | Steps (read-only or user-driven) |
|---|---|
| GraphicsDriver | Note the driver version; clean-install the current WHQL driver or roll back to the last stable one; check whether TDRs follow specific apps. |
| GpuInstability / GpuOverheating | Check GPU temperatures and fans under load; reseat the card and power connectors; test with factory clocks. |
| RamInstability | Run Windows Memory Diagnostic or MemTest86 (user-initiated); disable XMP/EXPO to test; check for BIOS updates. |
| CpuInstability / CpuOverheating | Check the cooler mount and paste; disable overclocks or undervolts; update the BIOS (microcode). |
| StorageFailure / StorageController | Back up data; check SMART in the vendor tool; update storage controller (e.g. RST) and SSD firmware; check cables. |
| DriverIncompatibility | Identify the module from the dump; update or roll back that driver; check recent driver changes. |
| PowerInstability | Note whether shutdowns happen under load; check PSU capacity and age, and the cabling; try another outlet or UPS. |
| MotherboardPcie | Update the BIOS; reseat PCIe devices; check the WHEA error source for the device. |
| WindowsKernel | Run `sfc /scannow` and `DISM /RestoreHealth` (user-initiated); check Windows Update history. |
| Unknown | Enable small memory dumps (if disabled); keep CrashLens running; check that dump creation works (volmgr 161). |
