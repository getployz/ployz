//! Keeping an automatic deploy rule to its branch's newest commit, whichever Server built
//! it and however long ago.

use ployz_core::{
    BranchHead, QualifiedService, RecallVersionsRequest, RuleId, ServiceId, ServiceName,
    authority::{
        AuthorityRefusal, AutoDeployRule, CommitSha, MismatchField, RuleBodyDigest, Signed,
        Timestamp, VersionId,
    },
};
use ployz_decide::{
    branch_head::{Place, ahead, newest, place, read_now},
    replaced_version::{Standing, standing},
};
use sha2::{Digest as _, Sha256};

use super::{Error, LocalMachine, admission::Admit};

/// One ID names one Service's build of one head under this exact body of the rule. The
/// Service goes by the name the rule signs, never the ID a caller sends. A branch that comes
/// back to a commit is another head.
fn build_id(
    rule: &Signed<AutoDeployRule>,
    service: &QualifiedService,
    head: &BranchHead,
) -> VersionId {
    let mut hash = Sha256::new();
    hash.update(b"ployz.rule.build.v1\0");
    hash.update(RuleBodyDigest::of(rule).as_bytes());
    hash.update(service.to_string().as_bytes());
    hash.update(b"\0");
    hash.update(head.commit.as_bytes());
    hash.update(head.since.as_millis().to_be_bytes());
    VersionId::from_bytes(hash.finalize().into())
}

/// Asks only where `rule`'s branch points. It names no version, so any Service of the rule
/// will do.
fn about_branch(rule: &AutoDeployRule, service: ServiceName) -> RecallVersionsRequest {
    RecallVersionsRequest {
        namespace: rule.namespace.clone(),
        service,
        service_id: ServiceId::random(),
        versions: Vec::new(),
        rule: Some(rule.rule),
    }
}

impl LocalMachine {
    /// Remember the `head` GitHub just named for `rule`'s branch. A preview rule follows many
    /// branches, so it keeps none.
    ///
    /// # Errors
    /// Returns when the record can't be read or written.
    pub(crate) async fn saw_head(
        &self,
        rule: &AutoDeployRule,
        head: BranchHead,
    ) -> Result<(), Error> {
        if rule.preview.is_some() {
            return Ok(());
        }
        let Ok(docker) = self.docker() else {
            return Ok(());
        };
        let specs = docker.specs();
        let now = Timestamp::now();
        let head = if ahead(head.at, now)
            && let Some(service) = rule.services.first()
        {
            let own = specs.branch_head(rule.rule).await;
            let own = own.map_err(crate::docker::Error::from)?;
            let request = about_branch(rule, service.name.clone());
            let peers = self.peers_recall(&request, &[]).await?;
            read_now(head.commit, &peers.heads(own), now)
        } else {
            head
        };
        let kept = specs.keep_branch_head(rule.rule, head).await;
        Ok(kept.map_err(crate::docker::Error::from)?)
    }

    /// The ID a copy of `service` from `commit` runs under, once every other Server that
    /// answers agrees it is still the newest commit of the rule's branch and nothing replaced
    /// it since. `None` checks nothing: Docker is unavailable, so no copy is made, or a Server
    /// from before this memory answers, which may have built `commit` and can't say so.
    ///
    /// # Errors
    /// The outer error is an unreadable record, or a commit read as the newest too long ago
    /// to trust while another Server is off. The inner one refuses the commit.
    pub(super) async fn newest_commit(
        &self,
        (signed, rule): (&Signed<AutoDeployRule>, RuleId),
        (service, service_id): (&QualifiedService, ServiceId),
        commit: CommitSha,
        now: Timestamp,
        admit: Admit,
    ) -> Result<Result<Option<VersionId>, AuthorityRefusal>, Error> {
        let Ok(docker) = self.docker() else {
            return Ok(Ok(None));
        };
        let specs = docker.specs();
        let mut request = RecallVersionsRequest {
            namespace: service.namespace.clone(),
            service: service.name.clone(),
            service_id,
            versions: Vec::new(),
            rule: Some(rule),
        };
        let own = specs.branch_head(rule).await;
        let own = own.map_err(crate::docker::Error::from)?;
        let peers = self.peers_recall(&request, &[]).await?;
        if peers.too_old {
            return Ok(Ok(None));
        }
        let heads = peers.heads(own);
        let refused = |field| Ok(Err(AuthorityRefusal::Mismatch { field }));
        let newest = newest(&heads, commit);
        let head = match (
            newest,
            place(newest.as_ref(), commit, !peers.silent.is_empty(), now),
        ) {
            (Some(head), Place::Newest) => head,
            (None, Place::Newest) | (_, Place::Older) => return refused(MismatchField::Commit),
            (_, Place::Unknown) => {
                return Err(Error::Unavailable(
                    "a server that is off may know a newer commit of this branch; push again, or start it",
                ));
            }
        };
        let build = build_id(signed, service, &head);
        request.versions = vec![build];
        let here = specs.recall_versions(request.clone()).await;
        let here = here.map_err(crate::docker::Error::from)?;
        if !here.iter().any(|memory| memory.held) {
            let there = self.peers_recall(&request, &peers.silent).await?;
            let there = there.answers.into_iter().flat_map(|answer| answer.versions);
            let memories = there.chain(here);
            if standing((head.since, now), memories, peers.silent.is_empty()) == Standing::Replaced
            {
                return refused(MismatchField::Replaced);
            }
        }
        if admit == Admit::Record {
            let kept = specs.keep_branch_head(rule, head).await;
            kept.map_err(crate::docker::Error::from)?;
        }
        Ok(Ok(Some(build)))
    }
}
