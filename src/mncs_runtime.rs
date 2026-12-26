//! Production MNCS policy runtime.
//!
//! This is the one boundary between Doctor's trusted host mechanisms and its
//! executable MNCS policy. The host owns filesystem discovery, launch-input
//! projection, and rendering; MNCS policy invokes the Stdlib process effect.
//! This runtime owns loading verified policy artifacts, retaining sessions,
//! validating typed transport, and exposing native decisions to orchestration.
//!
//! The twelve policy sources are frozen into one checked-in artifact generated
//! by the upstream compiler's import-resolution path. The shipped crate opens
//! those bytes directly, so production startup does not invoke a compiler and
//! all imported Doctor modules share one artifact/session identity.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::diagnostics::{DelimiterScanResult, DelimiterScanStatus, Severity};
use crate::discovery::{
    DirectoryDecision, DirectoryFacts, FileClass, FileFacts, NewlineStyle, SymlinkDecision,
    SymlinkFacts,
};
use crate::fix::Applicability;
use crate::fix::StopReason;
use crate::health::{CheckResult, Status};
use crate::migration::{MigrationVerdict, TransitionKind};
use crate::remediate::RemediationClass;
use crate::report::ExitCode;
use crate::verify::VerificationOutcome;
use crate::version::{
    LanguageVersion, NativeVersionParseOutcome, VersionClass, VERSION_TEXT_CHUNK_BYTES,
    VERSION_TEXT_SMALL_BYTES,
};

#[allow(non_camel_case_types, non_snake_case)]
// The upstream host-binding generator emits these mechanical forms. Keep the
// lint exceptions on this generated module so handwritten Doctor code remains
// covered by the repository's full Clippy gate.
#[allow(
    clippy::deref_addrof,
    clippy::needless_question_mark,
    clippy::redundant_closure
)]
#[path = "generated/doctor_version.rs"]
pub(crate) mod doctor_version;

#[allow(non_camel_case_types, non_snake_case)]
#[allow(
    clippy::deref_addrof,
    clippy::needless_question_mark,
    clippy::redundant_closure
)]
#[path = "generated/doctor_verify_process.rs"]
pub(crate) mod doctor_verify_process;

const POLICY_STEP_BUDGET: u64 = 512_000;
const DELIMITER_STEP_BUDGET: u64 = 16_000_000;
const DELIMITER_WINDOW_WIDTH: usize = 1_024;
const FAMILY_ARTIFACT: &[u8] = include_bytes!("../mncs/doctor/family.backend.json");
const VERIFY_PROCESS_ARTIFACT: &[u8] = include_bytes!("../mncs/doctor/verify-process.backend.json");
const DISCOVERY_TEXT_WIDTH: usize = 64;

fn discovery_prefix(value: &str) -> doctor_version::TextView {
    let bytes = value.as_bytes();
    let mut padded = vec![0u8; DISCOVERY_TEXT_WIDTH];
    let copied = bytes.len().min(DISCOVERY_TEXT_WIDTH);
    padded[..copied].copy_from_slice(&bytes[..copied]);
    doctor_version::TextView {
        bytes: padded,
        length: bytes.len() as u64,
    }
}

fn discovery_suffix(value: &str) -> doctor_version::TextView {
    let bytes = value.as_bytes();
    let start = bytes.len().saturating_sub(DISCOVERY_TEXT_WIDTH);
    let tail = &bytes[start..];
    let mut padded = vec![0u8; DISCOVERY_TEXT_WIDTH];
    padded[..tail.len()].copy_from_slice(tail);
    doctor_version::TextView {
        bytes: padded,
        length: tail.len() as u64,
    }
}

fn discovery_name(value: &str) -> doctor_version::NameView {
    doctor_version::NameView {
        prefix: discovery_prefix(value),
        suffix: discovery_suffix(value),
    }
}

struct ModuleSpec {
    key: &'static str,
    #[cfg(test)]
    source: &'static str,
    source_sha256: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/doctor_source_hashes.rs"));

#[cfg(test)]
const SOURCE_HASH_ARTIFACT_BYTES: &[u8] =
    include_bytes!("../mncs/doctor/source-sha256.backend.json");

/// Provenance for one embedded policy module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyModuleProvenance {
    pub source_sha256: String,
    pub artifact_identity: String,
    pub artifact_sha256: String,
}

/// Machine-readable provenance for the policy runtime that produced a report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyProvenance {
    pub engine: String,
    pub profile: String,
    pub backend: String,
    pub language_revision: String,
    pub family_source_sha256: String,
    #[serde(default)]
    pub source_digest_backend: String,
    #[serde(default)]
    pub source_digest_artifact_identity: String,
    #[serde(default)]
    pub source_digest_artifact_sha256: String,
    pub modules: BTreeMap<String, PolicyModuleProvenance>,
    #[serde(default)]
    pub entrypoints: Vec<String>,
}

/// A stable, fail-closed runtime error. `code` is suitable for machine
/// matching; `message` retains enough detail for a human failure report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeError {
    pub code: String,
    pub message: String,
}

/// Result of the MNCS transaction target policy. Filesystem observation and
/// byte hashing remain host mechanisms; this enum is the policy verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionTargetVerdict {
    Allow,
    Identical,
    Symlink,
    Stale,
    NonFile,
}

/// File-level evidence returned by the bounded MNCS scanner. The bytes and
/// their chunk boundaries remain host-owned; these fields are the policy
/// result produced after the scanner session has consumed every window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanSummary {
    pub has_bom: bool,
    pub newline: NewlineStyle,
    pub bare_lf: u64,
    pub crlf: u64,
    pub bare_cr: u64,
    pub chunks: usize,
    pub header: HeaderScanResult,
}

/// Source-header observations from the Doctor scanner policy. The host owns
/// byte acquisition and source-span projection; the native scanner owns the
/// shallow header and module-declaration recognition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderScanResult {
    pub header_present: bool,
    pub version_valid: bool,
    pub major: u32,
    pub minor: u32,
    pub start: usize,
    pub end: usize,
    pub module_decl_present: bool,
}

/// Decoder and scanner facts used by the native file-encoding health policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodingHealthFacts {
    pub valid_utf8: bool,
    pub has_bom: bool,
    pub mixed_newlines: bool,
}

/// Residual diagnostic policy returned by the shared Commons law.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResidualClassification {
    pub escalate: bool,
    pub degraded: bool,
}

/// Convergence-stop policy returned by the shared Commons law.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopClassification {
    pub escalate: bool,
    pub severity: Severity,
}

/// Bounded host facts and native verdicts for the Commons architecture
/// projection. JSON decoding and filesystem existence remain host mechanisms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArchitectureCapability {
    pub id: Option<String>,
    pub canonical_path: Option<String>,
    pub shadow_path: Option<String>,
    pub retirement_state: Option<String>,
}

pub(crate) struct ArchitectureClaimsHeaderFacts<'a> {
    pub schema: Option<&'a str>,
    pub architecture_claim: Option<&'a str>,
    pub model_identity: Option<&'a str>,
    pub language_claim: Option<&'a str>,
    pub language_identity: Option<&'a str>,
    pub profile_claim: Option<&'a str>,
    pub language_profile: Option<&'a str>,
}

pub(crate) struct ArchitectureCapabilityFacts<'a> {
    pub id: Option<&'a str>,
    pub canonical_path: Option<&'a str>,
    pub shadow_path: Option<&'a str>,
    pub shadow_state: Option<&'a str>,
    pub model_capabilities: &'a [ArchitectureCapability],
    pub root_available: bool,
    pub canonical_path_exists: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArchitectureModelDecision {
    pub schema_supported: bool,
    pub content_identity_valid: bool,
    pub value_too_long: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArchitectureHeaderDecision {
    pub schema_supported: bool,
    pub architecture_identity_drift: bool,
    pub language_identity_drift: bool,
    pub language_profile_drift: bool,
    pub value_too_long: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArchitectureCapabilityDecision {
    pub missing_claim_id: bool,
    pub found: bool,
    pub model_index: u64,
    pub canonical_path_drift: bool,
    pub stale_canonical_path: bool,
    pub shadow_path_drift: bool,
    pub shadow_state_drift: bool,
    pub value_too_long: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArchitectureContractDecision {
    pub resolved: bool,
    pub value_too_long: bool,
}

impl RuntimeError {
    fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RuntimeError {}

/// One retained session for the pure Doctor policy family plus a lazy session
/// for the process-effect verification module (opened only for `--verify-cmd`).
pub struct DoctorMncsRuntime {
    session: Arc<mncs_embed::Session>,
    verify_process_session: Arc<OnceLock<Result<mncs_embed::Session, RuntimeError>>>,
    provenance: PolicyProvenance,
    entrypoints: Mutex<Vec<String>>,
}

impl DoctorMncsRuntime {
    /// Open the verified, frozen Doctor policy family artifact.
    ///
    /// No partially initialized runtime is returned. An invalid artifact,
    /// unsupported backend, invalid artifact identity, or failed session
    /// open aborts the whole runtime so callers cannot mix MNCS and fallback
    /// policy accidentally.
    pub fn new() -> Result<Self, RuntimeError> {
        let raw_artifact_sha256 = sha256_hex(FAMILY_ARTIFACT);
        if raw_artifact_sha256 != FAMILY_ARTIFACT_SHA256 {
            return Err(RuntimeError::new(
                "mncs_runtime_artifact",
                format!(
                    "frozen Doctor family artifact digest mismatch: expected {FAMILY_ARTIFACT_SHA256}, found {raw_artifact_sha256}"
                ),
            ));
        }
        let artifact = mncs_embed::Artifact::from_json(FAMILY_ARTIFACT).map_err(|error| {
            RuntimeError::new(
                "mncs_runtime_artifact",
                format!("frozen Doctor family artifact refused: {error}"),
            )
        })?;
        if artifact.backend_name() != POLICY_BACKEND {
            return Err(RuntimeError::new(
                "mncs_runtime_artifact",
                format!(
                    "frozen Doctor family uses backend {}, expected {POLICY_BACKEND}",
                    artifact.backend_name()
                ),
            ));
        }
        let artifact_identity = artifact.artifact_identity().to_owned();
        let artifact_sha256 = artifact.digest().to_owned();
        let session = mncs_embed::Session::open(artifact).map_err(|error| {
            RuntimeError::new(
                "mncs_runtime_open",
                format!("frozen Doctor family session refused: {error}"),
            )
        })?;
        let mut module_provenance = BTreeMap::new();

        for spec in MODULES {
            module_provenance.insert(
                spec.key.to_owned(),
                PolicyModuleProvenance {
                    source_sha256: spec.source_sha256.to_owned(),
                    artifact_identity: artifact_identity.clone(),
                    artifact_sha256: artifact_sha256.clone(),
                },
            );
        }

        Ok(Self {
            session: Arc::new(session),
            verify_process_session: Arc::default(),
            provenance: PolicyProvenance {
                engine: "mncs".to_owned(),
                profile: POLICY_PROFILE.to_owned(),
                backend: POLICY_BACKEND.to_owned(),
                language_revision: MNCS_LANGUAGE_REV.to_owned(),
                family_source_sha256: FAMILY_SOURCE_SHA256.to_owned(),
                source_digest_backend: SOURCE_HASH_BACKEND.to_owned(),
                source_digest_artifact_identity: SOURCE_HASH_ARTIFACT_IDENTITY.to_owned(),
                source_digest_artifact_sha256: SOURCE_HASH_ARTIFACT_SHA256.to_owned(),
                modules: module_provenance,
                entrypoints: Vec::new(),
            },
            entrypoints: Mutex::new(Vec::new()),
        })
    }

    /// Get the process-wide production runtime. Initialization opens the
    /// frozen family once; all subsequent calls reuse the verified session.
    pub fn production() -> Result<&'static Self, RuntimeError> {
        static RUNTIME: OnceLock<Result<DoctorMncsRuntime, RuntimeError>> = OnceLock::new();
        match RUNTIME.get_or_init(Self::new) {
            Ok(runtime) => Ok(runtime),
            Err(error) => Err(error.clone()),
        }
    }

    /// Validate Commons model metadata through the native Doctor policy.
    pub(crate) fn architecture_model(
        &self,
        schema: Option<&str>,
        content_identity: Option<&str>,
    ) -> Result<ArchitectureModelDecision, RuntimeError> {
        let decision = doctor_version::check_model(
            &self.session,
            doctor_version::ModelInput {
                schema: native_text64(schema),
                content_identity: native_text128(content_identity),
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.architecture.v1", "check_model")?;
        Ok(ArchitectureModelDecision {
            schema_supported: decision.schema_supported,
            content_identity_valid: decision.content_identity_valid,
            value_too_long: decision.value_too_long,
        })
    }

    /// Compare project claims with the architecture and language identities
    /// through the native Doctor policy.
    pub(crate) fn architecture_claims_header(
        &self,
        facts: ArchitectureClaimsHeaderFacts<'_>,
    ) -> Result<ArchitectureHeaderDecision, RuntimeError> {
        let decision = doctor_version::check_claims_header(
            &self.session,
            doctor_version::ClaimsHeaderInput {
                schema: native_text64(facts.schema),
                architecture_claim: native_text128(facts.architecture_claim),
                model_identity: native_text128(facts.model_identity),
                language_claim: native_text128(facts.language_claim),
                language_identity: native_text128(facts.language_identity),
                profile_claim: native_text128(facts.profile_claim),
                language_profile: native_text128(facts.language_profile),
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.architecture.v1", "check_claims_header")?;
        Ok(ArchitectureHeaderDecision {
            schema_supported: decision.schema_supported,
            architecture_identity_drift: decision.architecture_identity_drift,
            language_identity_drift: decision.language_identity_drift,
            language_profile_drift: decision.language_profile_drift,
            value_too_long: decision.value_too_long,
        })
    }

    /// Validate one project capability claim against bounded model facts.
    pub(crate) fn architecture_capability(
        &self,
        facts: ArchitectureCapabilityFacts<'_>,
    ) -> Result<ArchitectureCapabilityDecision, RuntimeError> {
        if facts.model_capabilities.len() > 64 {
            return Err(RuntimeError::new(
                "mncs_value_contract",
                format!(
                    "architecture policy accepts at most 64 model capabilities, got {}",
                    facts.model_capabilities.len()
                ),
            ));
        }
        let model_capabilities = facts
            .model_capabilities
            .iter()
            .map(|item| doctor_version::ModelCapability {
                id: native_text64(item.id.as_deref()),
                canonical_path: native_text64(item.canonical_path.as_deref()),
                shadow_path: native_text64(item.shadow_path.as_deref()),
                retirement_state: native_text64(item.retirement_state.as_deref()),
            })
            .collect();
        let decision = doctor_version::check_capability(
            &self.session,
            doctor_version::CapabilityInput {
                claim_id: native_text64(facts.id),
                claim_canonical_path: native_text64(facts.canonical_path),
                claim_shadow_path: native_text64(facts.shadow_path),
                claim_shadow_state: native_text64(facts.shadow_state),
                model_capabilities,
                root_available: facts.root_available,
                canonical_path_exists: facts.canonical_path_exists,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.architecture.v1", "check_capability")?;
        Ok(ArchitectureCapabilityDecision {
            missing_claim_id: decision.missing_claim_id,
            found: decision.found,
            model_index: decision.model_index,
            canonical_path_drift: decision.canonical_path_drift,
            stale_canonical_path: decision.stale_canonical_path,
            shadow_path_drift: decision.shadow_path_drift,
            shadow_state_drift: decision.shadow_state_drift,
            value_too_long: decision.value_too_long,
        })
    }

    /// Resolve one declared contract against the bounded Commons model list.
    pub(crate) fn architecture_contract(
        &self,
        claim: &str,
        model_contracts: &[String],
    ) -> Result<ArchitectureContractDecision, RuntimeError> {
        if model_contracts.len() > 64 {
            return Err(RuntimeError::new(
                "mncs_value_contract",
                format!(
                    "architecture policy accepts at most 64 model contracts, got {}",
                    model_contracts.len()
                ),
            ));
        }
        let decision = doctor_version::check_contract(
            &self.session,
            doctor_version::ContractInput {
                claim: native_text64(Some(claim)),
                model_contracts: model_contracts
                    .iter()
                    .map(|value| native_text64(Some(value)))
                    .collect(),
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.architecture.v1", "check_contract")?;
        Ok(ArchitectureContractDecision {
            resolved: decision.resolved,
            value_too_long: decision.value_too_long,
        })
    }

    /// Share the admitted execution sessions while recording a worker's calls
    /// separately. The coordinator appends successful traces in source order.
    pub fn fork_trace(&self) -> Self {
        Self {
            session: self.session.clone(),
            verify_process_session: self.verify_process_session.clone(),
            provenance: self.provenance.clone(),
            entrypoints: Mutex::default(),
        }
    }

    pub fn append_trace(&self, worker: Self) -> Result<(), RuntimeError> {
        let trace_error = || RuntimeError::new("mncs_runtime_trace", "entrypoint trace poisoned");
        let worker_trace = worker.entrypoints.into_inner().map_err(|_| trace_error())?;
        let mut trace = self.entrypoints.lock().map_err(|_| trace_error())?;
        for entrypoint in worker_trace {
            if !trace.contains(&entrypoint) {
                trace.push(entrypoint);
            }
        }
        Ok(())
    }

    /// Snapshot provenance, including entrypoints successfully executed so
    /// far in this process.
    pub fn provenance(&self) -> Result<PolicyProvenance, RuntimeError> {
        let mut provenance = self.provenance.clone();
        provenance.entrypoints = self
            .entrypoints
            .lock()
            .map_err(|_| RuntimeError::new("mncs_runtime_trace", "entrypoint trace poisoned"))?
            .clone();
        Ok(provenance)
    }

    /// Classify one repair applicability through the shared Commons policy.
    /// The host projects the closed applicability enum to its stable code;
    /// Commons owns the class decision.
    pub fn classify_repair(
        &self,
        applicability: Applicability,
        granted: bool,
    ) -> Result<RemediationClass, RuntimeError> {
        let code = match applicability {
            Applicability::Safe => 0,
            Applicability::SemanticallyProven => 1,
            Applicability::Review => 2,
            Applicability::Manual => 3,
        };
        self.classify_repair_code(code, granted)
    }

    /// Classify an explicitly projected applicability code. Exposed for
    /// independent tests of the Commons fail-closed behavior on unknowns.
    pub fn classify_repair_code(
        &self,
        code: i64,
        granted: bool,
    ) -> Result<RemediationClass, RuntimeError> {
        let class = doctor_version::classify_repair(
            &self.session,
            code,
            granted,
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.remediate.v1", "classify_repair")?;
        Ok(match class {
            doctor_version::RemediationClass::safe_automatic => RemediationClass::SafeAutomatic,
            doctor_version::RemediationClass::bounded_reconciliation => {
                RemediationClass::BoundedReconciliation
            }
            doctor_version::RemediationClass::escalation => RemediationClass::Escalation,
        })
    }

    /// Classify a convergence stop. `StopReason` is projected to Commons'
    /// stable closed integer vocabulary at this boundary.
    pub fn classify_stop(
        &self,
        stopped: StopReason,
        validated: bool,
    ) -> Result<StopClassification, RuntimeError> {
        let code = match stopped {
            StopReason::Fixpoint => 0,
            StopReason::BudgetExhausted => 1,
            StopReason::Oscillation => 2,
            StopReason::EditConflict => 3,
        };
        self.classify_stop_code(code, validated)
    }

    /// Classify a projected stop code, including unknown codes for
    /// independent fail-closed verification.
    pub fn classify_stop_code(
        &self,
        code: i64,
        validated: bool,
    ) -> Result<StopClassification, RuntimeError> {
        let disposition = doctor_version::classify_stop(
            &self.session,
            code,
            validated,
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.remediate.v1", "classify_stop")?;
        Ok(StopClassification {
            escalate: disposition.escalate,
            severity: host_remediation_severity(disposition.severity),
        })
    }

    /// Classify residual severity through Commons. Unknown severity codes
    /// remain available to independent tests and fail closed in native code.
    pub fn classify_residual_code(
        &self,
        code: i64,
    ) -> Result<ResidualClassification, RuntimeError> {
        let disposition = doctor_version::classify_residual(
            &self.session,
            code,
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.remediate.v1", "classify_residual")?;
        Ok(ResidualClassification {
            escalate: disposition.escalate,
            degraded: disposition.degraded,
        })
    }

    /// Classify a closed Doctor severity value through Commons.
    pub fn classify_residual(
        &self,
        severity: Severity,
    ) -> Result<ResidualClassification, RuntimeError> {
        self.classify_residual_code(severity_code(severity))
    }

    /// Count files with native-classified residual warnings.
    pub fn degraded_files(
        &self,
        diagnostics: &BTreeMap<String, Vec<crate::diagnostics::Diagnostic>>,
    ) -> Result<usize, RuntimeError> {
        let mut degraded = 0;
        for file_diagnostics in diagnostics.values() {
            let mut file_is_degraded = false;
            for diagnostic in file_diagnostics {
                if self
                    .classify_residual_code(severity_code(diagnostic.severity))?
                    .degraded
                {
                    file_is_degraded = true;
                    break;
                }
            }
            degraded += usize::from(file_is_degraded);
        }
        Ok(degraded)
    }

    /// Count blocker escalations from the Commons residual classification.
    pub fn blocker_count(
        &self,
        escalations: &[crate::remediate::Escalation],
    ) -> Result<usize, RuntimeError> {
        let mut blockers = 0;
        for escalation in escalations {
            if self.classify_residual(escalation.severity)?.escalate {
                blockers += 1;
            }
        }
        Ok(blockers)
    }

    /// Classify one finding-count pair through the health policy session.
    pub fn check_status(
        &self,
        error_count: u64,
        warning_count: u64,
    ) -> Result<Status, RuntimeError> {
        let status = doctor_version::check_status(
            &self.session,
            doctor_version::CheckStatusInput {
                error_count,
                warning_count,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.health.v1", "check_status")?;
        Ok(host_status(status))
    }

    /// Classify the UTF-8, BOM, and mixed-newline observations with MNCS.
    /// Info means that the corresponding fact does not produce a finding.
    pub fn encoding_health_severities(
        &self,
        facts: EncodingHealthFacts,
    ) -> Result<[Severity; 3], RuntimeError> {
        let severities = doctor_version::encoding_severities(
            &self.session,
            doctor_version::EncodingFacts {
                valid_utf8: facts.valid_utf8,
                has_bom: facts.has_bom,
                mixed_newlines: facts.mixed_newlines,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.health.v1", "encoding_severities")?;
        let severities: [doctor_version::Severity; 3] =
            severities.try_into().map_err(|values: Vec<_>| {
                RuntimeError::new(
                    "mncs_value_contract",
                    format!(
                        "health encoding policy returned {} severities; expected 3",
                        values.len()
                    ),
                )
            })?;
        Ok(severities.map(host_health_severity))
    }

    /// Apply MNCS health-status policy to host-collected findings and return
    /// the MNCS overall status. The host still owns finding text and source
    /// collection; status classification and aggregation are live MNCS calls.
    pub fn apply_health_policy(&self, checks: &mut [CheckResult]) -> Result<Status, RuntimeError> {
        if checks.len() > 8 {
            return Err(RuntimeError::new(
                "mncs_value_contract",
                format!(
                    "health policy accepts at most 8 checks, got {}",
                    checks.len()
                ),
            ));
        }
        let mut statuses = Vec::with_capacity(checks.len());
        for check in &mut *checks {
            let errors = check
                .findings
                .iter()
                .filter(|finding| finding.severity == Severity::Error)
                .count() as u64;
            let warnings = check
                .findings
                .iter()
                .filter(|finding| finding.severity == Severity::Warning)
                .count() as u64;
            let infos = check
                .findings
                .iter()
                .filter(|finding| finding.severity == Severity::Info)
                .count() as u64;
            let check_kind = native_health_check_kind(&check.id)?;
            let status = doctor_version::check_status_with_skip(
                &self.session,
                doctor_version::CheckStatusWithSkipInput {
                    check: check_kind,
                    error_count: errors,
                    warning_count: warnings,
                    info_count: infos,
                    skipped: check.status == Status::Skipped,
                },
                mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
            )
            .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
            self.record_entrypoint("doctor.health.v1", "check_status_with_skip")?;
            check.status = host_status(status);
            statuses.push(status);
        }
        let mut packed = statuses;
        packed.resize(8, doctor_version::Status::Pass);
        let overall = doctor_version::overall(
            &self.session,
            doctor_version::OverallInput {
                statuses: packed,
                count: checks.len() as u64,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.health.v1", "overall")?;
        Ok(host_status(overall))
    }

    /// Apply the MNCS report exit policy to already classified checks.
    pub fn exit_for(
        &self,
        checks: &[CheckResult],
        review_blocked: bool,
        verification: Option<&VerificationOutcome>,
    ) -> Result<ExitCode, RuntimeError> {
        if checks.len() > 8 {
            return Err(RuntimeError::new(
                "mncs_value_contract",
                format!(
                    "report policy accepts at most 8 checks, got {}",
                    checks.len()
                ),
            ));
        }
        let mut statuses: Vec<doctor_version::Status> = checks
            .iter()
            .map(|check| native_status(check.status))
            .collect();
        statuses.resize(8, doctor_version::Status::Pass);
        let worst = doctor_version::overall(
            &self.session,
            doctor_version::OverallInput {
                statuses,
                count: checks.len() as u64,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.health.v1", "overall")?;
        let verified = verification.is_some();
        let verify_passed = verification.is_none_or(|outcome| outcome.passed);
        let decision = doctor_version::exit_for(
            &self.session,
            doctor_version::ExitInput {
                worst,
                review_blocked,
                verified,
                verify_passed,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.report.v1", "exit_for")?;
        Ok(match decision {
            doctor_version::ExitDecision::Healthy => ExitCode::Healthy,
            doctor_version::ExitDecision::Findings => ExitCode::Findings,
            doctor_version::ExitDecision::ReviewRequired => ExitCode::ReviewRequired,
            doctor_version::ExitDecision::VerificationFailed => ExitCode::VerificationFailed,
        })
    }

    /// Parse one X.Y version token through the production policy session.
    /// The host splits only at UTF-8 boundaries; grammar and classification of
    /// every chunk remain in the native policy state machine.
    pub(crate) fn parse_version_text(
        &self,
        value: &str,
    ) -> Result<NativeVersionParseOutcome, RuntimeError> {
        let mut state = doctor_version::VersionParseState {
            position: 0,
            phase: 0,
            major: 0,
            minor: 0,
            major_digits: false,
            minor_digits: false,
            failed: false,
        };
        let mut start = 0usize;
        while start < value.len() {
            let remaining = value.len() - start;
            let width = if remaining <= VERSION_TEXT_SMALL_BYTES {
                VERSION_TEXT_SMALL_BYTES
            } else {
                VERSION_TEXT_CHUNK_BYTES
            };
            let mut end = start.saturating_add(width).min(value.len());
            while !value.is_char_boundary(end) {
                end -= 1;
            }
            if end == start {
                return Err(RuntimeError::new(
                    "mncs_value_contract",
                    "native version parser could not advance at a UTF-8 boundary",
                ));
            }
            let (bytes, length) = native_text_bytes(Some(&value[start..end]), width);
            state = if width == VERSION_TEXT_SMALL_BYTES {
                doctor_version::parse_chunk16(
                    &self.session,
                    doctor_version::VersionText16 { bytes, length },
                    state,
                    mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
                )
                .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?
            } else {
                doctor_version::parse_chunk64(
                    &self.session,
                    doctor_version::VersionText64 { bytes, length },
                    state,
                    mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
                )
                .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?
            };
            self.record_entrypoint(
                "doctor.version.v1",
                if width == VERSION_TEXT_SMALL_BYTES {
                    "parse_chunk16"
                } else {
                    "parse_chunk64"
                },
            )?;
            if state.failed {
                break;
            }
            start = end;
        }
        let parsed = doctor_version::finish_parse(
            &self.session,
            state,
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.version.v1", "finish_parse")?;
        if !parsed.valid {
            return Ok(NativeVersionParseOutcome::Invalid);
        }
        let major = u32::try_from(parsed.major).map_err(|_| {
            RuntimeError::new(
                "mncs_value_contract",
                "native version major is outside the host u32 domain",
            )
        })?;
        let minor = u32::try_from(parsed.minor).map_err(|_| {
            RuntimeError::new(
                "mncs_value_contract",
                "native version minor is outside the host u32 domain",
            )
        })?;
        Ok(NativeVersionParseOutcome::Parsed(LanguageVersion::new(
            major, minor,
        )))
    }

    /// Run version classification through the production policy session.
    /// Registry data remains host-owned and is passed as the current profile.
    pub fn classify_version(&self, version: LanguageVersion) -> Result<VersionClass, RuntimeError> {
        let current = crate::version::current_version();
        let class = doctor_version::classify(
            &self.session,
            doctor_version::VersionInput {
                major: version.major as i64,
                minor: version.minor as i64,
                current_major: current.major as i64,
                current_minor: current.minor as i64,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.version.v1", "classify")?;
        match class {
            doctor_version::VersionClass::Current => Ok(VersionClass::Current),
            doctor_version::VersionClass::Sealed => Ok(VersionClass::Sealed),
            doctor_version::VersionClass::Unsupported => Ok(VersionClass::Unsupported),
            doctor_version::VersionClass::Unknown => Ok(VersionClass::Unknown),
        }
    }

    /// Decide whether one observed target may participate in a transaction.
    /// This is deliberately called during real transaction validation, not
    /// only from parity tests.
    pub fn transaction_target_verdict(
        &self,
        expected_present: bool,
        actual_present: bool,
        is_symlink: bool,
        is_file: bool,
        fingerprint_matches: bool,
        identical: bool,
    ) -> Result<TransactionTargetVerdict, RuntimeError> {
        let verdict = doctor_version::validate_target(
            &self.session,
            doctor_version::TransactionTargetInput {
                expected_present,
                actual_present,
                is_symlink,
                is_file,
                fingerprint_matches,
                identical,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.transaction.v1", "validate_target")?;
        match verdict {
            doctor_version::TransactionTargetVerdict::Allow => Ok(TransactionTargetVerdict::Allow),
            doctor_version::TransactionTargetVerdict::Identical => {
                Ok(TransactionTargetVerdict::Identical)
            }
            doctor_version::TransactionTargetVerdict::Symlink => {
                Ok(TransactionTargetVerdict::Symlink)
            }
            doctor_version::TransactionTargetVerdict::Stale => Ok(TransactionTargetVerdict::Stale),
            doctor_version::TransactionTargetVerdict::NonFile => {
                Ok(TransactionTargetVerdict::NonFile)
            }
        }
    }

    /// Decide directory traversal policy from host-acquired facts. MNCS
    /// classifies the bounded name view through the shared Stdlib scanner.
    pub fn discovery_directory_decision(
        &self,
        facts: DirectoryFacts,
    ) -> Result<DirectoryDecision, RuntimeError> {
        let decision = doctor_version::directory_decision(
            &self.session,
            doctor_version::DirectoryDecisionInput {
                name: discovery_name(&facts.name),
                extra_excluded: facts.extra_excluded,
                is_symlink: facts.is_symlink,
                follow_symlink: facts.follow_symlink,
                cycle: facts.cycle,
                depth: facts.depth,
                max_depth: facts.max_depth,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.discovery.v1", "directory_decision")?;
        match decision {
            doctor_version::DirectoryDecision::Descend => Ok(DirectoryDecision::Descend),
            doctor_version::DirectoryDecision::SkipDepth => Ok(DirectoryDecision::SkipDepth),
            doctor_version::DirectoryDecision::SkipExcluded => Ok(DirectoryDecision::SkipExcluded),
            doctor_version::DirectoryDecision::SkipCycle => Ok(DirectoryDecision::SkipCycle),
            doctor_version::DirectoryDecision::SkipSymlink => Ok(DirectoryDecision::SkipSymlink),
        }
    }

    /// Decide symlink traversal and file-follow policy from host-observed
    /// target facts. The host still acquires metadata and applies effects.
    pub fn discovery_symlink_decision(
        &self,
        facts: SymlinkFacts,
    ) -> Result<SymlinkDecision, RuntimeError> {
        let decision = doctor_version::symlink_decision(
            &self.session,
            doctor_version::SymlinkDecisionInput {
                target: facts.target,
                follow_file: facts.follow_file,
                follow_directory: facts.follow_directory,
                cycle: facts.cycle,
                depth: facts.depth,
                max_depth: facts.max_depth,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.discovery.v1", "symlink_decision")?;
        match decision {
            doctor_version::SymlinkDecision::FollowFile => Ok(SymlinkDecision::FollowFile),
            doctor_version::SymlinkDecision::DescendDirectory => {
                Ok(SymlinkDecision::DescendDirectory)
            }
            doctor_version::SymlinkDecision::SkipDepth => Ok(SymlinkDecision::SkipDepth),
            doctor_version::SymlinkDecision::SkipCycle => Ok(SymlinkDecision::SkipCycle),
            doctor_version::SymlinkDecision::SkipDirectory => Ok(SymlinkDecision::SkipDirectory),
            doctor_version::SymlinkDecision::SkipFile => Ok(SymlinkDecision::SkipFile),
            doctor_version::SymlinkDecision::SkipUnresolvable => {
                Ok(SymlinkDecision::SkipUnresolvable)
            }
        }
    }

    /// Classify a host-observed file name/extension pair in MNCS.
    pub fn discovery_file_class(&self, facts: FileFacts) -> Result<FileClass, RuntimeError> {
        let class = doctor_version::file_class(
            &self.session,
            doctor_version::FileClassInput {
                name: discovery_name(&facts.name),
                extension: discovery_prefix(&facts.extension),
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.discovery.v1", "file_class")?;
        match class {
            doctor_version::FileClass::Ignore => Ok(FileClass::Ignore),
            doctor_version::FileClass::Source => Ok(FileClass::Source),
            doctor_version::FileClass::ForgeManifest => Ok(FileClass::ForgeManifest),
            doctor_version::FileClass::WorkspaceManifest => Ok(FileClass::WorkspaceManifest),
            doctor_version::FileClass::ManifestJson => Ok(FileClass::ManifestJson),
            doctor_version::FileClass::Cargo => Ok(FileClass::Cargo),
        }
    }

    /// Feed arbitrary source bytes through the bounded MNCS scanner in
    /// 64-byte windows, retaining its fixed scanner state across calls.
    /// This is the production ingress path for BOM/newline and shallow
    /// header/module facts; callers need not materialize a larger MNCS value
    /// than one view.
    pub fn scan_bytes(&self, bytes: &[u8]) -> Result<ScanSummary, RuntimeError> {
        let mut state = doctor_version::stream_init(
            &self.session,
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.scanner.v1", "stream_init")?;
        let mut chunks = 0usize;
        for chunk in bytes.chunks(64) {
            state = doctor_version::stream_feed(
                &self.session,
                chunk.to_vec(),
                state,
                mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
            )
            .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
            self.record_entrypoint("doctor.scanner.v1", "stream_feed")?;
            chunks += 1;
        }
        let result = doctor_version::stream_finish(
            &self.session,
            state,
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.scanner.v1", "stream_finish")?;
        let state: [u64; 6] = state_array(result.byte_state)?;
        let header = header_scan_result_from_native(result.header_result)?;
        let newline = match result.newline_style {
            doctor_version::ScannerNewlineStyle::_None => NewlineStyle::None,
            doctor_version::ScannerNewlineStyle::Lf => NewlineStyle::Lf,
            doctor_version::ScannerNewlineStyle::Crlf => NewlineStyle::Crlf,
            doctor_version::ScannerNewlineStyle::Mixed => NewlineStyle::Mixed,
        };
        Ok(ScanSummary {
            has_bom: state[1] == 1,
            newline,
            bare_lf: state[2],
            crlf: state[3],
            bare_cr: state[4],
            chunks,
            header,
        })
    }

    /// Stream valid source text through the MNCS shallow header scanner.
    /// Header recognition, version token parsing, and module declaration
    /// detection are native policy; Rust only carries the bounded window and
    /// checks that returned offsets and version coordinates fit host types.
    pub fn scan_header(&self, bytes: &[u8]) -> Result<HeaderScanResult, RuntimeError> {
        Ok(self.scan_bytes(bytes)?.header)
    }

    /// Scan delimiter balance through the MNCS streaming state machine.
    /// The host supplies bounded byte windows and carries the fixed state
    /// between calls; lexical mode, delimiter matching, mismatch detection,
    /// and the final unclosed-opener decision stay in MNCS.
    pub fn scan_delimiters(&self, bytes: &[u8]) -> Result<DelimiterScanResult, RuntimeError> {
        let mut state = doctor_version::delimiter_init(
            &self.session,
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.scanner.v1", "delimiter_init")?;
        for chunk in bytes.chunks(DELIMITER_WINDOW_WIDTH) {
            state = doctor_version::delimiter_feed(
                &self.session,
                chunk.to_vec(),
                state,
                mncs_embed::CallOptions::budgeted(DELIMITER_STEP_BUDGET),
            )
            .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
            self.record_entrypoint("doctor.scanner.v1", "delimiter_feed")?;
            if state.verdict != 0 {
                break;
            }
        }

        let result = doctor_version::delimiter_finish(
            &self.session,
            state,
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.scanner.v1", "delimiter_finish")?;
        let offset = usize::try_from(result.offset).map_err(|_| {
            RuntimeError::new(
                "mncs_value_contract",
                "delimiter scanner offset does not fit the host span domain",
            )
        })?;
        let status = match result.status {
            doctor_version::DelimiterStatus::Balanced => DelimiterScanStatus::Balanced,
            doctor_version::DelimiterStatus::Unbalanced => DelimiterScanStatus::Unbalanced,
            doctor_version::DelimiterStatus::CapacityExceeded => {
                DelimiterScanStatus::CapacityExceeded
            }
        };
        Ok(DelimiterScanResult { status, offset })
    }

    /// Ask MNCS whether a repair loop should stop. `None` means continue;
    /// the concrete stop reason is decoded before it reaches orchestration.
    pub fn fix_stop_rule(
        &self,
        planned_empty: bool,
        fired_before: bool,
        iterations: u32,
        budget: u32,
    ) -> Result<Option<StopReason>, RuntimeError> {
        let decision = doctor_version::stop_rule(
            &self.session,
            doctor_version::StopRuleInput {
                planned_empty,
                fired_before,
                iterations: u64::from(iterations),
                budget: u64::from(budget),
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.fix.v1", "stop_rule")?;
        match decision {
            doctor_version::StopDecision::Continue => Ok(None),
            doctor_version::StopDecision::Fixpoint => Ok(Some(StopReason::Fixpoint)),
            doctor_version::StopDecision::BudgetExhausted => Ok(Some(StopReason::BudgetExhausted)),
            doctor_version::StopDecision::Oscillation => Ok(Some(StopReason::Oscillation)),
        }
    }

    /// Detect a previously fired provider over the bounded state window.
    pub fn fix_seen_before(&self, fired: &[u64], id: u64) -> Result<bool, RuntimeError> {
        if fired.len() > 8 {
            return Err(RuntimeError::new(
                "mncs_value_contract",
                format!(
                    "fix state accepts at most 8 fired providers, got {}",
                    fired.len()
                ),
            ));
        }
        let mut packed = fired.to_vec();
        packed.resize(8, 0);
        let verdict = doctor_version::seen_before(
            &self.session,
            doctor_version::SeenBeforeInput {
                fired: packed,
                count: fired.len() as u64,
                id,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.fix.v1", "seen_before")?;
        Ok(matches!(verdict, doctor_version::SeenVerdict::Seen))
    }

    /// Decide whether two edit spans conflict through the live edit policy.
    pub fn edits_pair_conflict(
        &self,
        a_start: u64,
        a_end: u64,
        b_start: u64,
        b_end: u64,
    ) -> Result<bool, RuntimeError> {
        let verdict = doctor_version::pair_conflict(
            &self.session,
            doctor_version::PairConflictInput {
                a_start,
                a_end,
                b_start,
                b_end,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.edits.v1", "pair_conflict")?;
        Ok(matches!(verdict, doctor_version::ConflictVerdict::Conflict))
    }

    /// Validate the structural verdict of a host-loaded migration plan.
    /// Transition knowledge and provenance remain host data; MNCS decides
    /// whether the resulting path is actionable or blocked by an unknown
    /// edge.
    pub fn migration_plan_verdict(
        &self,
        from: LanguageVersion,
        to: LanguageVersion,
        kinds: &[TransitionKind],
    ) -> Result<MigrationVerdict, RuntimeError> {
        if kinds.len() > 16 {
            return Err(RuntimeError::new(
                "mncs_value_contract",
                format!(
                    "migration policy accepts at most 16 edges, got {}",
                    kinds.len()
                ),
            ));
        }
        let mut packed: Vec<doctor_version::TransitionKind> =
            kinds.iter().copied().map(native_transition_kind).collect();
        packed.resize(16, doctor_version::TransitionKind::Noop);
        let verdict = doctor_version::plan_verdict(
            &self.session,
            doctor_version::PlanInput {
                from_minor: version_coordinate(from),
                to_minor: version_coordinate(to),
                kinds: packed,
                count: kinds.len() as u64,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.migration.v1", "plan_verdict")?;
        Ok(match verdict {
            doctor_version::MigrationVerdict::Planned => MigrationVerdict::Planned,
            doctor_version::MigrationVerdict::Noop => MigrationVerdict::Noop,
            doctor_version::MigrationVerdict::DowngradeRefused => {
                MigrationVerdict::DowngradeRefused
            }
            doctor_version::MigrationVerdict::OfflineRefused => MigrationVerdict::OfflineRefused,
            doctor_version::MigrationVerdict::Blocked => MigrationVerdict::Blocked,
        })
    }

    /// Compose verification evidence through the live verification policy.
    pub fn verify_compose(
        &self,
        errors_before: usize,
        errors_after: usize,
        idempotent: bool,
        external_pass: bool,
    ) -> Result<bool, RuntimeError> {
        let delta = doctor_version::delta_ok(
            &self.session,
            doctor_version::DeltaInput {
                errors_before: errors_before as u64,
                errors_after: errors_after as u64,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.verify.v1", "delta_ok")?;
        let verdict = doctor_version::compose(
            &self.session,
            doctor_version::ComposeInput {
                delta,
                idempotent,
                external_pass,
            },
            mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
        )
        .map_err(|error| RuntimeError::new("mncs_value_contract", error.to_string()))?;
        self.record_entrypoint("doctor.verify.v1", "compose")?;
        Ok(matches!(verdict, doctor_version::VerificationVerdict::Pass))
    }

    fn verify_process_session(&self) -> Result<&mncs_embed::Session, RuntimeError> {
        let cell = self.verify_process_session.get_or_init(|| {
            let actual_sha256 = sha256_hex(VERIFY_PROCESS_ARTIFACT);
            if actual_sha256 != VERIFY_PROCESS_ARTIFACT_SHA256 {
                return Err(RuntimeError::new(
                    "mncs_runtime_artifact",
                    format!(
                        "frozen Doctor verify_process artifact digest mismatch: expected {VERIFY_PROCESS_ARTIFACT_SHA256}, found {actual_sha256}"
                    ),
                ));
            }
            let artifact =
                mncs_embed::Artifact::from_json(VERIFY_PROCESS_ARTIFACT).map_err(|error| {
                    RuntimeError::new(
                        "mncs_runtime_artifact",
                        format!("frozen Doctor verify_process artifact refused: {error}"),
                    )
                })?;
            if artifact.backend_name() != VERIFY_PROCESS_BACKEND {
                return Err(RuntimeError::new(
                    "mncs_runtime_artifact",
                    format!(
                        "frozen Doctor verify_process uses backend {}, expected {VERIFY_PROCESS_BACKEND}",
                        artifact.backend_name()
                    ),
                ));
            }
            mncs_embed::Session::open(artifact).map_err(|error| {
                RuntimeError::new(
                    "mncs_runtime_open",
                    format!("frozen Doctor verify_process session refused: {error}"),
                )
            })
        });
        match cell {
            Ok(session) => Ok(session),
            Err(error) => Err(error.clone()),
        }
    }

    /// Execute one verification request through the native Doctor policy and
    /// Stdlib process effect. The host supplies only the bounded launch data;
    /// MNCS builds the process request and classifies its observed outcome.
    pub(crate) fn execute_verification_process(
        &self,
        input: doctor_verify_process::ProcessInput,
    ) -> Result<doctor_verify_process::ProcessOutcome, RuntimeError> {
        let program = String::from_utf8(input.program.clone()).map_err(|error| {
            RuntimeError::new(
                "mncs_process_request",
                format!("process executable is not valid UTF-8: {error}"),
            )
        })?;
        let mut options = mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET);
        options.grants.push(mncs_embed::Grant {
            capability: "process_capability".to_owned(),
            locator: program,
            bytes: Vec::new(),
        });
        let session = self.verify_process_session()?;
        let outcome = doctor_verify_process::execute(session, input, options).map_err(|error| {
            RuntimeError::new(
                "mncs_process_execution",
                format!("native process verification failed: {error}"),
            )
        })?;
        self.record_entrypoint("doctor.verify_process.v1", "execute")?;
        Ok(outcome)
    }

    fn record_entrypoint(&self, module: &str, function: &str) -> Result<(), RuntimeError> {
        let entrypoint = format!("{module}::{function}");
        let mut trace = self
            .entrypoints
            .lock()
            .map_err(|_| RuntimeError::new("mncs_runtime_trace", "entrypoint trace poisoned"))?;
        if !trace.iter().any(|seen| seen == &entrypoint) {
            trace.push(entrypoint);
        }
        Ok(())
    }
}

/// Host SHA-256 verifies the frozen Doctor artifact. Tests also use it as an
/// independent oracle for the MNCS-generated source and policy identities.
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn native_text64(value: Option<&str>) -> doctor_version::Text64 {
    let (bytes, length) = native_text_bytes(value, 64);
    doctor_version::Text64 {
        bytes,
        length,
        present: value.is_some(),
    }
}

fn native_text128(value: Option<&str>) -> doctor_version::Text128 {
    let (bytes, length) = native_text_bytes(value, 128);
    doctor_version::Text128 {
        bytes,
        length,
        present: value.is_some(),
    }
}

fn native_text_bytes(value: Option<&str>, width: usize) -> (Vec<u8>, u64) {
    let bytes = value.unwrap_or_default().as_bytes();
    let mut bounded = vec![0; width];
    let copied = bytes.len().min(width);
    bounded[..copied].copy_from_slice(&bytes[..copied]);
    (bounded, bytes.len() as u64)
}

/// Rebuild the identity preimage for an independent host-side test oracle.
#[cfg(test)]
fn policy_identity_material() -> Vec<u8> {
    let mut material = Vec::with_capacity(1024);
    for field in [
        POLICY_PROFILE.as_bytes(),
        POLICY_BACKEND.as_bytes(),
        MNCS_LANGUAGE_REV.as_bytes(),
        FAMILY_ARTIFACT_SHA256.as_bytes(),
        VERIFY_PROCESS_BACKEND.as_bytes(),
        VERIFY_PROCESS_ARTIFACT_SHA256.as_bytes(),
        SOURCE_HASH_BACKEND.as_bytes(),
        SOURCE_HASH_ARTIFACT_FILE_SHA256.as_bytes(),
        FAMILY_SOURCE_SHA256.as_bytes(),
    ] {
        material.extend_from_slice(field);
        material.push(0);
    }
    for spec in MODULES {
        material.extend_from_slice(spec.key.as_bytes());
        material.push(0);
        material.extend_from_slice(spec.source_sha256.as_bytes());
        material.push(0);
    }
    material
}

/// Policy identity generated by executing the canonical MNCS SHA-256 kernel
/// during Cargo's incremental build step. Reading this value is constant time
/// and performs no hashing or policy-runtime initialization.
pub fn static_policy_identity() -> String {
    STATIC_POLICY_IDENTITY.to_owned()
}

fn version_coordinate(version: LanguageVersion) -> i64 {
    i64::from(version.major) * 1_000 + i64::from(version.minor)
}

fn state_array<const N: usize>(values: Vec<u64>) -> Result<[u64; N], RuntimeError> {
    if values.len() != N {
        return Err(RuntimeError::new(
            "mncs_value_contract",
            format!(
                "expected scanner state width {N}, returned {}",
                values.len()
            ),
        ));
    }
    let mut output = [0_u64; N];
    output.copy_from_slice(&values);
    Ok(output)
}

fn header_scan_result_from_native(
    result: doctor_version::HeaderScanResult,
) -> Result<HeaderScanResult, RuntimeError> {
    let start = usize::try_from(result.start).map_err(|_| {
        RuntimeError::new(
            "mncs_value_contract",
            "header scan start offset does not fit the host span domain",
        )
    })?;
    let end = usize::try_from(result.end).map_err(|_| {
        RuntimeError::new(
            "mncs_value_contract",
            "header scan end offset does not fit the host span domain",
        )
    })?;
    let major = u32::try_from(result.major).map_err(|_| {
        RuntimeError::new(
            "mncs_value_contract",
            "header scan major version does not fit the host version domain",
        )
    })?;
    let minor = u32::try_from(result.minor).map_err(|_| {
        RuntimeError::new(
            "mncs_value_contract",
            "header scan minor version does not fit the host version domain",
        )
    })?;
    Ok(HeaderScanResult {
        header_present: result.header_present,
        version_valid: result.version_valid,
        major,
        minor,
        start,
        end,
        module_decl_present: result.module_decl_present,
    })
}

fn native_status(status: Status) -> doctor_version::Status {
    match status {
        Status::Pass => doctor_version::Status::Pass,
        Status::Warning => doctor_version::Status::Warning,
        Status::Fail => doctor_version::Status::Fail,
        Status::Skipped => doctor_version::Status::Skipped,
    }
}

fn severity_code(severity: Severity) -> i64 {
    match severity {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Info => 2,
    }
}

fn host_health_severity(severity: doctor_version::Severity) -> Severity {
    match severity {
        doctor_version::Severity::Info => Severity::Info,
        doctor_version::Severity::Warning => Severity::Warning,
        doctor_version::Severity::Error => Severity::Error,
    }
}

fn host_remediation_severity(severity: doctor_version::RemediationSeverity) -> Severity {
    match severity {
        doctor_version::RemediationSeverity::error => Severity::Error,
        doctor_version::RemediationSeverity::warning => Severity::Warning,
        doctor_version::RemediationSeverity::info => Severity::Info,
    }
}

fn native_health_check_kind(id: &str) -> Result<doctor_version::HealthCheckKind, RuntimeError> {
    use doctor_version::HealthCheckKind as Kind;
    match id {
        "source-parse-health" => Ok(Kind::SourceParseHealth),
        "header-health" => Ok(Kind::HeaderHealth),
        "version-drift" => Ok(Kind::VersionDrift),
        "newline-encoding" => Ok(Kind::NewlineEncoding),
        "manifest-health" => Ok(Kind::ManifestHealth),
        "toolchain-health" => Ok(Kind::ToolchainHealth),
        "language-knowledge" => Ok(Kind::LanguageKnowledge),
        "migration-availability" => Ok(Kind::MigrationAvailability),
        _ => Err(RuntimeError::new(
            "mncs_value_contract",
            format!("unknown native health-check identity: {id}"),
        )),
    }
}

fn host_status(status: doctor_version::Status) -> Status {
    match status {
        doctor_version::Status::Pass => Status::Pass,
        doctor_version::Status::Warning => Status::Warning,
        doctor_version::Status::Fail => Status::Fail,
        doctor_version::Status::Skipped => Status::Skipped,
    }
}

fn native_transition_kind(kind: TransitionKind) -> doctor_version::TransitionKind {
    match kind {
        TransitionKind::Noop => doctor_version::TransitionKind::Noop,
        TransitionKind::Metadata => doctor_version::TransitionKind::Metadata,
        TransitionKind::Source => doctor_version::TransitionKind::Source,
        TransitionKind::Unknown => doctor_version::TransitionKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type NewlineCase<'a> = (&'a [u8], NewlineStyle, u64, u64, u64, usize);

    #[test]
    fn runtime_loads_all_modules_and_records_provenance() {
        let runtime = DoctorMncsRuntime::new().expect("production policy runtime");
        let provenance = runtime.provenance().expect("provenance");
        assert_eq!(provenance.engine, "mncs");
        assert_eq!(provenance.profile, POLICY_PROFILE);
        assert_eq!(provenance.backend, POLICY_BACKEND);
        assert_eq!(provenance.language_revision, MNCS_LANGUAGE_REV);
        assert_eq!(
            provenance.family_source_sha256,
            sha256_hex(include_str!("../mncs/doctor_family.mncs").as_bytes())
        );
        assert_eq!(
            sha256_hex(SOURCE_HASH_ARTIFACT_BYTES),
            SOURCE_HASH_ARTIFACT_FILE_SHA256,
            "the native digest artifact remains pinned"
        );
        assert!(!provenance.source_digest_artifact_identity.is_empty());
        assert!(!provenance.source_digest_artifact_sha256.is_empty());
        assert_eq!(provenance.source_digest_backend, SOURCE_HASH_BACKEND);
        assert_eq!(provenance.modules.len(), MODULES.len());
        for spec in MODULES {
            assert_eq!(
                provenance.modules[spec.key].source_sha256,
                sha256_hex(spec.source.as_bytes()),
                "native source digest for {}",
                spec.key
            );
        }
        assert_eq!(
            provenance
                .modules
                .values()
                .map(|module| module.artifact_identity.as_str())
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            1
        );
        assert!(provenance
            .modules
            .values()
            .all(|module| !module.source_sha256.is_empty()
                && !module.artifact_identity.is_empty()
                && !module.artifact_sha256.is_empty()));
    }

    #[test]
    fn native_process_verdict_preserves_exit_deadline_and_unknown_states() {
        let runtime = DoctorMncsRuntime::new().expect("production policy runtime");
        let vp_session = runtime
            .verify_process_session()
            .expect("lazy verify_process session");
        let cases = [
            (
                doctor_verify_process::StatusInput {
                    exit_code: 0,
                    has_exit_code: true,
                    success: true,
                    timed_out: false,
                },
                doctor_verify_process::ProcessVerdict::Pass,
            ),
            (
                doctor_verify_process::StatusInput {
                    exit_code: 7,
                    has_exit_code: true,
                    success: false,
                    timed_out: false,
                },
                doctor_verify_process::ProcessVerdict::Fail,
            ),
            (
                doctor_verify_process::StatusInput {
                    exit_code: 137,
                    has_exit_code: true,
                    success: false,
                    timed_out: true,
                },
                doctor_verify_process::ProcessVerdict::TimedOut,
            ),
            (
                doctor_verify_process::StatusInput {
                    exit_code: 0,
                    has_exit_code: false,
                    success: false,
                    timed_out: false,
                },
                doctor_verify_process::ProcessVerdict::Unknown,
            ),
            (
                doctor_verify_process::StatusInput {
                    exit_code: 0,
                    has_exit_code: true,
                    success: false,
                    timed_out: false,
                },
                doctor_verify_process::ProcessVerdict::Unknown,
            ),
        ];
        for (input, expected) in cases {
            let actual = doctor_verify_process::classify_process_verdict(
                vp_session,
                input,
                mncs_embed::CallOptions::budgeted(POLICY_STEP_BUDGET),
            )
            .expect("native process verdict");
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn legacy_policy_provenance_defaults_native_digest_metadata() {
        let legacy = serde_json::json!({
            "engine": "mncs",
            "profile": "0.16",
            "backend": "mncs-research-bytecode",
            "language_revision": "legacy-revision",
            "family_source_sha256": "legacy-family-digest",
            "modules": {},
            "entrypoints": []
        });
        let provenance: PolicyProvenance =
            serde_json::from_value(legacy).expect("older provenance remains readable");
        assert!(provenance.source_digest_backend.is_empty());
        assert!(provenance.source_digest_artifact_identity.is_empty());
        assert!(provenance.source_digest_artifact_sha256.is_empty());
    }

    #[test]
    fn production_policy_calls_are_session_reused_and_typed() {
        let runtime = DoctorMncsRuntime::new().expect("production policy runtime");
        assert_eq!(runtime.check_status(0, 0).unwrap(), Status::Pass);
        assert_eq!(runtime.check_status(0, 2).unwrap(), Status::Warning);
        assert_eq!(runtime.check_status(1, 0).unwrap(), Status::Fail);
        assert_eq!(
            runtime
                .classify_version(LanguageVersion::new(0, 18))
                .unwrap(),
            VersionClass::Current
        );
        assert_eq!(
            runtime
                .classify_version(LanguageVersion::new(0, 17))
                .unwrap(),
            VersionClass::Sealed
        );
        assert!(!runtime.fix_seen_before(&[], 17).unwrap());
        assert!(runtime.fix_seen_before(&[17], 17).unwrap());
        let provenance = runtime.provenance().unwrap();
        assert!(provenance
            .entrypoints
            .iter()
            .any(|entrypoint| entrypoint == "doctor.health.v1::check_status"));
        assert!(provenance
            .entrypoints
            .iter()
            .any(|entrypoint| entrypoint == "doctor.version.v1::classify"));
        assert!(provenance
            .entrypoints
            .iter()
            .any(|entrypoint| entrypoint == "doctor.fix.v1::seen_before"));
    }

    #[test]
    fn production_health_check_kind_controls_info_promotion() {
        let runtime = DoctorMncsRuntime::new().expect("production policy runtime");
        let cases = [
            ("source-parse-health", Status::Pass),
            ("header-health", Status::Pass),
            ("version-drift", Status::Warning),
            ("newline-encoding", Status::Pass),
            ("manifest-health", Status::Pass),
            ("toolchain-health", Status::Pass),
            ("language-knowledge", Status::Pass),
            ("migration-availability", Status::Pass),
        ];
        for (id, expected) in cases {
            let mut checks = [CheckResult {
                id: id.to_owned(),
                title: id.to_owned(),
                status: Status::Pass,
                findings: vec![crate::health::Finding {
                    severity: Severity::Info,
                    message: "independent expected advisory".to_owned(),
                    path: None,
                    explanation: String::new(),
                    suggested_action: String::new(),
                }],
            }];
            runtime
                .apply_health_policy(&mut checks)
                .expect("native health policy");
            assert_eq!(checks[0].status, expected, "{id}");
        }
    }

    #[test]
    fn production_health_policy_rejects_unknown_check_identity() {
        let runtime = DoctorMncsRuntime::new().expect("production policy runtime");
        let mut checks = [CheckResult {
            id: "unknown-health-check".to_owned(),
            title: "unknown".to_owned(),
            status: Status::Pass,
            findings: Vec::new(),
        }];
        let error = runtime
            .apply_health_policy(&mut checks)
            .expect_err("unknown health checks must fail closed");
        assert!(error
            .to_string()
            .contains("unknown native health-check identity"));
    }

    #[test]
    fn static_policy_identity_is_deterministic_and_content_bound() {
        let first = static_policy_identity();
        let second = static_policy_identity();
        assert_eq!(first, second);
        assert_eq!(first.len(), 64);
        assert_eq!(first, sha256_hex(&policy_identity_material()));
        assert_ne!(first, sha256_hex(FAMILY_ARTIFACT));
        assert_ne!(first, FAMILY_ARTIFACT_SHA256);
    }

    #[test]
    fn chunked_scanner_carries_bom_and_newline_state_across_windows() {
        let runtime = DoctorMncsRuntime::new().expect("production policy runtime");
        let mut bytes = vec![0xef, 0xbb, 0xbf];
        bytes.extend_from_slice(b"mncs 0.16;");
        bytes.extend(std::iter::repeat_n(b'x', 50));
        bytes.extend_from_slice(b"\r\nline\nmodule sample;\r");
        let summary = runtime.scan_bytes(&bytes).expect("scan");
        assert!(summary.has_bom);
        assert_eq!(summary.newline, NewlineStyle::Mixed);
        assert_eq!(summary.crlf, 1);
        assert_eq!(summary.bare_lf, 1);
        assert_eq!(summary.bare_cr, 1);
        assert_eq!(summary.chunks, 2);
        let provenance = runtime.provenance().unwrap();
        assert!(provenance
            .entrypoints
            .iter()
            .any(|entrypoint| entrypoint == "doctor.scanner.v1::stream_feed"));
        assert!(provenance
            .entrypoints
            .iter()
            .any(|entrypoint| entrypoint == "doctor.scanner.v1::stream_finish"));
    }

    #[test]
    fn native_newline_style_matches_independent_edge_case_expectations() {
        let runtime = DoctorMncsRuntime::new().expect("production policy runtime");
        // Expectations are literal behavioral contracts, independent of the
        // classifier implementation. Bare CR alone remains `none`; when it
        // accompanies LF or CRLF it contributes to a mixed-style result.
        let cases: &[NewlineCase<'_>] = &[
            (b"", NewlineStyle::None, 0, 0, 0, 0),
            (b"a\nb", NewlineStyle::Lf, 1, 0, 0, 1),
            (b"a\r\nb", NewlineStyle::Crlf, 0, 1, 0, 1),
            (b"a\r\nb\nc", NewlineStyle::Mixed, 1, 1, 0, 1),
            (b"a\rb", NewlineStyle::None, 0, 0, 1, 1),
            (b"a\nb\rc", NewlineStyle::Mixed, 1, 0, 1, 1),
            (b"a\r\nb\rc", NewlineStyle::Mixed, 0, 1, 1, 1),
        ];
        for &(bytes, expected, lf, crlf, bare_cr, chunks) in cases {
            let summary = runtime.scan_bytes(bytes).expect("scan newline sample");
            assert_eq!(summary.newline, expected, "input {bytes:?}");
            assert_eq!(summary.bare_lf, lf, "input {bytes:?}");
            assert_eq!(summary.crlf, crlf, "input {bytes:?}");
            assert_eq!(summary.bare_cr, bare_cr, "input {bytes:?}");
            assert_eq!(summary.chunks, chunks, "input {bytes:?}");
        }

        let mut boundary = vec![b'x'; 63];
        boundary.extend_from_slice(b"\r\n");
        let summary = runtime.scan_bytes(&boundary).expect("scan split CRLF");
        assert_eq!(summary.newline, NewlineStyle::Crlf);
        assert_eq!(summary.crlf, 1);
        assert_eq!(summary.bare_lf, 0);
        assert_eq!(summary.bare_cr, 0);
        assert_eq!(summary.chunks, 2);
    }

    #[test]
    fn combined_source_stream_returns_header_and_module_facts() {
        let runtime = DoctorMncsRuntime::new().expect("production policy runtime");
        let mut bytes = b"mncs 0.16;\n".to_vec();
        bytes.extend(std::iter::repeat_n(b'x', 50));
        bytes.extend_from_slice(b"\nmodule sample;");

        let summary = runtime.scan_bytes(&bytes).expect("combined scan");
        assert!(summary.header.header_present);
        assert!(summary.header.version_valid);
        assert_eq!((summary.header.major, summary.header.minor), (0, 16));
        assert_eq!((summary.header.start, summary.header.end), (0, 10));
        assert!(summary.header.module_decl_present);
        assert_eq!(summary.chunks, 2);
        assert!(runtime
            .provenance()
            .unwrap()
            .entrypoints
            .iter()
            .any(|entrypoint| entrypoint == "doctor.scanner.v1::stream_feed"));
    }
}
