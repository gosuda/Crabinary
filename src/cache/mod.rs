//! Content-addressed generation store and ordered dependency validation (`SPEC.md` 4, 6).

mod manifest;
mod policy;
mod read_log;
mod store;

pub use manifest::{
    GenerationManifest, K1Input, LOGICAL_TARGET, LOGICAL_WORKSPACE, MANIFEST_FORMAT_VERSION,
    StoredArtifactEntry, UpstreamArtifactKey, compute_k1, hash_dir_tree, is_safe_relative_subpath,
    remap_arg_to_logical, remap_from_logical, remap_to_logical,
};
pub use policy::{
    BucketStats, BuildPolicySnapshot, CachePolicyKind, CostSample, DEFAULT_MIN_POLICY_SAMPLES,
    PolicyDecision, PolicySampleLedger, ReadOutcome, RejectionReason, fixed33_default_for_query,
};
pub use read_log::{
    DepReadResolver, OrderedValidationOutcome, is_negative_lookup_kind, record_negative_lookup,
    validate_ordered,
};
pub use store::{
    CachePublishStatus, ComparisonLease, GcReport, GenerationLease, GenerationRequest,
    GenerationStore, LookupResult, MaterializeMethod, PublishOutcome, StagedGeneration,
    default_store_dir,
};
