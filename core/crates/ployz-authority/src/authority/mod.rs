//! Statements a customer's own key signs and a Machine verifies for itself.
//!
//! Cloud carries these but cannot mint them: a Machine checks the signature against the
//! keys it trusts, checks every bound field against the request in hand, and keeps
//! its own record of what it already acted on. Joins, key changes, signed versions,
//! automatic deploy rules, copies of a Volume and a Trash's restores, restores into a new
//! Volume and empties each have a
//! statement type here, and
//! [`TrustedKeys::covers`] says which trusted key may sign each. A proposal signs an ordered plan
//! of steps once, and each step travels unsigned with the bundle in its envelope.

pub mod admission;
pub mod birth;
pub mod bucket;
pub mod confirmation;
pub mod copy;
pub mod coverage;
pub mod deploy;
pub mod join;
pub mod key;
pub mod keys;
pub mod login;
pub mod mirror_stop;
mod open;
pub mod preview_draft;
pub mod private_access;
pub mod proposal;
pub mod receipt;
pub mod recovery;
pub mod refusal;
pub mod removal;
pub mod retire;
pub mod rule;
pub mod rule_draft;
pub mod scope;
pub mod session;
pub mod shown;
pub mod source;
pub mod summary;
pub mod trash;
pub mod trusted_key;
pub mod validity;
pub mod version;
pub mod version_draft;

pub use crate::backup::RecordDigest;
use crate::canonical;
pub use crate::canonical::{CanonicalError, StepDigest, Timestamp};
pub use admission::{DataReach, admit_preview, needs_signature, reach};
pub use birth::{
    Against, Approved, Before, BirthError, Births, Held, HeldContainer, MountLines, Mounts,
    PlannedVolume, PlannedVolumes, StorageView, Unknown,
};
pub use bucket::{
    BucketApproval, BucketFacts, BucketRecord, InstalledBucket, VerifiedBucket, bucket_challenge,
};
pub use confirmation::{
    ConfirmationDraft, ConfirmationFacts, ConfirmationStep, ConfirmationTerms,
    ConfirmationVerified, ConfirmationWindow, ConfirmedMirror, ConfirmedVolume, SkippedHolder,
};
pub use copy::{CopyDraft, CopyFacts, CopyStep, CopyTerms, CopyVerified, CopyWindow};
pub use deploy::{ApprovedChange, PayloadDigest};
pub use join::{JoinApproval, Member, PasskeyJoinDraft};
pub use key::{
    GRANT_MOVED, KeyChange, KeyFacts, KeyMember, KeyRef, KeyStep, KeyVerified, NewKey,
    PasskeyDeviceDraft, PasskeyRemovalDraft, Prior,
};
pub use keys::{
    Approver, KeySignature, OwnPrompt, OwnSession, Purpose, Signed, Signer, SignerKey,
    SigningPublicKey, Statement,
};
pub use login::{LoginAccepted, LoginApproval, LoginFacts, LoginNonce, LoginTerms};
pub use mirror_stop::{
    MirrorEnd, MirrorStopDraft, MirrorStopFacts, MirrorStopStep, MirrorStopTerms,
};
pub use ployz_model::{AttestKey, RecipientKey, RuleId};
pub use preview_draft::{PreviewBasis, PreviewSummary};
pub use private_access::{
    AuthKeyDigest, KeyApproval, PrivateAccessApproval, PrivateAccessFacts, PrivateAccessTerms,
    key_approval_challenge,
};
pub use proposal::{ProposalApproval, ProposalRef, ProposalStep, StepKind};
pub use receipt::{Installation, ReceiptProof, ReceiptPurpose, ReceiptTrust, Receipted};
pub use recovery::{
    Declared, HolderRef, Recover, RecoveryDeclaration, RecoveryFacts, UnixSeconds,
    verify_declaration, verify_recover,
};
pub use refusal::{AuthorityRefusal, MismatchField, NamedVolume};
pub use removal::{RemovalApproval, RemovalFacts, RemovalTerms};
pub use retire::{RetireDraft, RetireFacts, RetireStep, RetireTerms};
pub use rule::{
    AutoDeployRule, BuildClaim, BuildPolicy, BuildStage, BuiltImageDigest, ChargedAuthority,
    CommitApproval, CommitAuthority, CommitSha, GithubClaims, GithubSource, KeptRule,
    PREVIEW_NAMESPACE, PinnedService, PolicyDigest, PreviewTerms, RegistryPin, RegistrySource,
    RuleBodyDigest, RuleEvidence, RuleFacts, RuleIdentity, RuleProof, RuleService, RuleSource,
    SealedDigest, SelectedCommit, SelectedFacts, SelectedRole, VerifiedBuild, preview_template,
};
pub use rule_draft::{
    RuleBasis, RuleDraft, RuleDraftError, RuleImageView, RuleSummary, RuleTerms, SourceSummary,
};
pub use scope::{
    Ask, Cap, CapSet, Grant, GrantKind, GrantVolume, KeyKind, KeyName, KeyPlace, KeyPlaces,
    KeyScope, PlaceService, Reach, TrustedGrant, ValueReach,
};
pub use session::{
    EndSession, Ending, Evidence, GrantDigest, InSession, SessionAdmission, SessionClock,
    SessionGrant, SessionTerms, SessionWitness, SignedBodyDigest, VersionBodyDigest,
};
pub use source::{
    ReviewedSource, SOURCE_IMAGE_PREFIX, SignedSource, SourceBuildMac, SourceBuilt, SourceError,
};
pub use summary::{
    ChangeSummary, ConfigDiff, DiffLine, DiffSign, ImageView, PortChange, RowChip, RowRisk,
    RowShows, SummaryBase, SummaryRow, VariableChange, VariablePart, VariableView,
};
pub use trash::{
    TrashAction, TrashApproval, TrashAsk, TrashFacts, TrashIntoApproval, TrashIntoAsk,
    TrashIntoTerms, TrashTerms,
};
pub use trusted_key::{
    Passkey, PasskeyAccount, PasskeyApprover, PasskeyAssertion, PasskeyPublicKey, TrustedKey,
    TrustedKeys, TrustedPasskey,
};
pub use version::{Budget, Charged, ServiceVersion, Start, VersionAdmitted, VersionFacts};

#[cfg(test)]
#[path = "newtype_wire_tests.rs"]
mod newtype_wire_tests;
