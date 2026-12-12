//! Applications, APKs, permissions, AppOps and app-private files.

mod apk;
mod appops;
mod artifact;
mod diff;
mod files;
mod install;
mod package;
mod permissions;

pub use apk::{
    ApkInfo, ApkInspector, ApkSignatureStatus, ApkVerificationReport, VerifyCheck, VerifyOptions,
};
pub use appops::{AppOpState, AppOps};
pub use artifact::{ApkArtifact, ApkArtifactKind, ApkArtifactSummary, SplitApk};
pub use diff::{
    APK_DIFF_SCHEMA_VERSION, ApkDiff, Equivalence, FieldComparison, FieldStatus,
    InstalledApkIdentity, compare, inspect_installed,
};
pub use files::{
    AppFileTransfer, AppFiles, AppStateDump, PrefsDump, generic_wire_dump, parse_preferences_pb,
};
pub use install::{InstallOptions, InstallResult, InstalledPackage, SignatureDiagnosis};
pub use package::{
    AppLaunch, AppManager, AppStateExpectation, AppStates, IntentExtra, IntentOutput, IntentSpec,
    PackageInfo, ProcessState,
};
pub use permissions::{PermissionState, Permissions};
