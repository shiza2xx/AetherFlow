//! A single private, short-lived offer for a user-armed Character viewport.
//! Local requests are untrusted metadata, never authentication or consent.
use crate::{
    characters,
    viewer_capture::{self, CaptureProof, Owner, Prepared, Source},
    viewer_inspect,
    workspace::Slot,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[path = "viewer_capture_request_mailbox.rs"]
mod mailbox;
use mailbox::Mailbox;

pub(crate) const TTL: Duration = Duration::from_secs(60);
const TTL_MS: u64 = 60_000;
pub(crate) const CHANGED: &str = "The armed view or request changed. No requested PNG was saved.";
pub(crate) const BUSY: &str = "The local viewport request mailbox is busy. Try again.";
type R<T> = Result<T, String>;

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().try_into().unwrap_or(0))
}

pub(crate) fn parse_id(value: &str) -> R<Uuid> {
    if value.len() != 36 {
        return Err("Pass an exact canonical offer or request ID.".into());
    }
    Uuid::parse_str(value)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == value)
        .ok_or_else(|| "Pass an exact canonical offer or request ID.".into())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Binding {
    pub project_id: String,
    pub character_id: String,
    pub slot: String,
    pub revision_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) card_epoch: Option<u64>,
}

impl Binding {
    pub(crate) fn of(source: &Source) -> Self {
        Self {
            project_id: source.owner.project.clone(),
            character_id: source.owner.card.clone(),
            slot: source.slot.label().into(),
            revision_sha256: source.revision.id().into(),
            card_epoch: None,
        }
    }

    fn valid(&self) -> bool {
        crate::projects::valid_id(&self.project_id)
            && characters::valid_id(&self.character_id)
            && Slot::parse(&self.slot).is_some()
            && characters::valid_digest(&self.revision_sha256)
    }

    fn owner(&self, root: &Path) -> Owner {
        Owner {
            root: root.to_owned(),
            project: self.project_id.clone(),
            card: self.character_id.clone(),
        }
    }

    fn live_epoch(&self, root: &Path) -> R<u64> {
        if !self.valid() {
            return Err("Pass the exact Character Review slot and revision SHA-256.".into());
        }
        let owner = self.owner(root);
        owner.check()?;
        let review =
            viewer_inspect::review(root, &root.join("characters").join(&self.character_id))
                .map_err(|_| CHANGED)?;
        let slot = Slot::parse(&self.slot).ok_or(CHANGED)?;
        if review
            .get(slot)
            .is_none_or(|r| r.id() != self.revision_sha256)
        {
            return Err(CHANGED.into());
        }
        Ok(review.card_epoch())
    }

    fn live(&self, root: &Path) -> R<()> {
        if self.live_epoch(root)? != self.card_epoch.unwrap_or(0) {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Offer {
    pub id: Uuid,
    pub scope: Binding,
    issued_at_unix_ms: u64,
    expires_at_unix_ms: u64,
}

impl Offer {
    fn fresh(&self, now: u64) -> bool {
        self.issued_at_unix_ms <= now && now < self.expires_at_unix_ms
    }

    pub(crate) fn still_fresh(&self) -> bool {
        self.fresh(now_ms())
    }

    fn fields(&self, state: &str) -> Value {
        json!({
            "status":state,"offerId":self.id,"projectId":self.scope.project_id,
            "characterId":self.scope.character_id,"slot":self.scope.slot,
            "revisionSha256":self.scope.revision_sha256,"expiresAtUnixMs":self.expires_at_unix_ms,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Phase {
    Offered,
    Pending {
        request: Uuid,
    },
    Declined {
        request: Uuid,
    },
    Disarmed {
        request: Option<Uuid>,
    },
    Claimed {
        request: Uuid,
        claim: Uuid,
        capture: Uuid,
        prepared: Option<CaptureProof>,
    },
}

impl Phase {
    fn request(&self) -> Option<Uuid> {
        match self {
            Self::Offered => None,
            Self::Pending { request }
            | Self::Declined { request }
            | Self::Claimed { request, .. } => Some(*request),
            Self::Disarmed { request } => *request,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: u8,
    offer: Offer,
    phase: Phase,
}

impl Record {
    fn valid(&self) -> bool {
        if self.format != 1
            || self.offer.id.is_nil()
            || !self.offer.scope.valid()
            || self.offer.issued_at_unix_ms == 0
            || self.offer.issued_at_unix_ms.checked_add(TTL_MS)
                != Some(self.offer.expires_at_unix_ms)
            || self.phase.request().is_some_and(|id| id.is_nil())
        {
            return false;
        }
        match &self.phase {
            Phase::Claimed {
                claim,
                capture,
                prepared,
                ..
            } => {
                !claim.is_nil()
                    && !capture.is_nil()
                    && prepared
                        .as_ref()
                        .is_none_or(|p| p.id == *capture && p.valid())
            }
            _ => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Claim {
    offer: Offer,
    request: Uuid,
    nonce: Uuid,
    pub capture_id: Uuid,
}

impl Claim {
    fn matches(&self, row: &Record) -> bool {
        row.offer == self.offer
            && matches!(&row.phase, Phase::Claimed { request, claim, capture, .. }
                if *request == self.request && *claim == self.nonce && *capture == self.capture_id)
    }
}

pub(crate) fn arm(root: &Path, mut scope: Binding) -> R<Offer> {
    let epoch = scope.live_epoch(root)?;
    scope.card_epoch = (epoch > 0).then_some(epoch);
    let mut box_guard = Mailbox::open(root, &scope.project_id, true)?.ok_or(CHANGED)?;
    // Validate any previous metadata before replacing it. An explicit new
    // native arm supersedes its old single-slot request; it never adopts it.
    box_guard.load()?;
    scope.live(root)?;
    let now = now_ms();
    let offer = Offer {
        id: Uuid::new_v4(),
        scope,
        issued_at_unix_ms: now,
        expires_at_unix_ms: now.checked_add(TTL_MS).ok_or(CHANGED)?,
    };
    box_guard.write(&Record {
        format: 1,
        offer: offer.clone(),
        phase: Phase::Offered,
    })?;
    Ok(offer)
}

pub(crate) fn discover(root: &Path, project: &str, character: &str) -> R<Value> {
    let owner = Owner {
        root: root.into(),
        project: project.into(),
        card: character.into(),
    };
    owner.check()?;
    let Some(mut box_guard) = Mailbox::open(root, project, false)? else {
        return Ok(json!({"status":"unavailable"}));
    };
    let Some(row) = box_guard.load()? else {
        return Ok(json!({"status":"unavailable"}));
    };
    if row.offer.scope.character_id != character
        || !matches!(row.phase, Phase::Offered)
        || !row.offer.still_fresh()
        || row.offer.scope.live(root).is_err()
    {
        return Ok(json!({"status":"unavailable"}));
    }
    box_guard.recheck()?;
    Ok(row.offer.fields("offered"))
}

pub(crate) fn submit_or_status(
    root: &Path,
    binding: Binding,
    offer: Uuid,
    request: Uuid,
    submit: bool,
) -> R<Value> {
    if !binding.valid() || offer.is_nil() || request.is_nil() {
        return Err("Pass an exact Character Review offer, request and source.".into());
    }
    binding.owner(root).check()?;
    let Some(mut box_guard) = Mailbox::open(root, &binding.project_id, false)? else {
        return Ok(json!({"status":"notFound"}));
    };
    let Some(mut row) = box_guard.load()? else {
        return Ok(json!({"status":"notFound"}));
    };
    let saved = &row.offer.scope;
    if row.offer.id != offer
        || saved.project_id != binding.project_id
        || saved.character_id != binding.character_id
        || saved.slot != binding.slot
        || saved.revision_sha256 != binding.revision_sha256
    {
        return Ok(json!({"status":"notFound"}));
    }
    if row.phase == Phase::Offered && submit {
        if !row.offer.still_fresh() {
            return Ok(json!({"status":"expired","requestId":request}));
        }
        row.offer.scope.live(root)?;
        row.phase = Phase::Pending { request };
        box_guard.write(&row)?;
    }
    if row.phase.request() != Some(request) {
        if submit && row.phase.request().is_some() {
            return Err("This offer already has a different request.".into());
        }
        return Ok(json!({"status":"notFound"}));
    }
    let mut result = row.offer.fields(match &row.phase {
        Phase::Pending { .. } if !row.offer.still_fresh() => "expired",
        Phase::Pending { .. } => "queuedUnacknowledged",
        Phase::Declined { .. } => "declined",
        Phase::Disarmed { .. } => "interrupted",
        Phase::Claimed { .. } if !row.offer.still_fresh() => "interrupted",
        Phase::Claimed { .. } => "approvalRecorded",
        Phase::Offered => unreachable!("an offer has no request"),
    });
    result["requestId"] = json!(request);
    if let Phase::Claimed {
        prepared: Some(proof),
        ..
    } = &row.phase
    {
        match viewer_capture::verify_reservation(
            binding.owner(root),
            &binding.slot,
            &binding.revision_sha256,
            proof,
        ) {
            Ok(Some(package)) => {
                box_guard.recheck()?;
                if package.recheck().is_ok() {
                    result["status"] = json!("saved");
                    result["captureId"] = json!(proof.id);
                    result["pngSha256"] = json!(proof.png_sha256);
                    return Ok(result);
                }
                result["status"] = json!("interrupted");
            }
            Ok(None) => (),
            Err(_) => result["status"] = json!("interrupted"),
        }
    }
    // A recorded offer, queue, or approval is not evidence that an app is
    // still listening. No fallback to an earlier ordinary save.
    box_guard.recheck()?;
    Ok(result)
}

pub(crate) fn pending(root: &Path, offer: &Offer) -> R<Option<Uuid>> {
    if !offer.still_fresh() {
        return Err(CHANGED.into());
    }
    let mut box_guard = Mailbox::open(root, &offer.scope.project_id, false)?.ok_or(CHANGED)?;
    let row = box_guard
        .load()?
        .filter(|row| &row.offer == offer)
        .ok_or(CHANGED)?;
    match row.phase {
        Phase::Offered => Ok(None),
        Phase::Pending { request } => Ok(Some(request)),
        _ => Err(CHANGED.into()),
    }
}

pub(crate) fn claim(root: &Path, offer: &Offer, request: Uuid) -> R<Claim> {
    let mut box_guard = Mailbox::open(root, &offer.scope.project_id, false)?.ok_or(CHANGED)?;
    let mut row = box_guard
        .load()?
        .filter(|r| &r.offer == offer && r.phase == (Phase::Pending { request }))
        .ok_or(CHANGED)?;
    if !offer.still_fresh() {
        return Err(CHANGED.into());
    }
    offer.scope.live(root)?;
    let claim = Claim {
        offer: offer.clone(),
        request,
        nonce: Uuid::new_v4(),
        capture_id: Uuid::new_v4(),
    };
    row.phase = Phase::Claimed {
        request,
        claim: claim.nonce,
        capture: claim.capture_id,
        prepared: None,
    };
    box_guard.write(&row)?;
    Ok(claim)
}

pub(crate) fn reserve(root: &Path, claim: &Claim, proof: CaptureProof) -> R<()> {
    let mut box_guard =
        Mailbox::open(root, &claim.offer.scope.project_id, false)?.ok_or(CHANGED)?;
    let mut row = box_guard
        .load()?
        .filter(|r| claim.matches(r))
        .ok_or(CHANGED)?;
    if !claim.offer.still_fresh() || proof.id != claim.capture_id || !proof.valid() {
        return Err(CHANGED.into());
    }
    let Phase::Claimed { prepared, .. } = &mut row.phase else {
        return Err(CHANGED.into());
    };
    if prepared.is_some() {
        return Err(CHANGED.into());
    }
    *prepared = Some(proof);
    box_guard.write(&row)
}

pub(crate) fn publish(
    root: &Path,
    claim: &Claim,
    prepared: Prepared,
    deadline: Instant,
) -> R<(u32, u32)> {
    let scope = &claim.offer.scope;
    if !prepared.can_reply_to(&scope.owner(root), &scope.slot, &scope.revision_sha256) {
        return Err(CHANGED.into());
    }
    let mut box_guard = Mailbox::open(root, &scope.project_id, false)?.ok_or(CHANGED)?;
    let row = box_guard
        .load()?
        .filter(|r| claim.matches(r))
        .ok_or(CHANGED)?;
    if !claim.offer.still_fresh()
        || !matches!(row.phase, Phase::Claimed { prepared: Some(ref proof), .. }
            if *proof == prepared.proof())
    {
        return Err(CHANGED.into());
    }
    // Keep the claim lock through the original no-replace publisher. The
    // precommitted digests make that pair itself the only acknowledgement.
    prepared.publish_checked(|| {
        scope.live(root)?;
        box_guard.recheck()?;
        if Instant::now() >= deadline || !claim.offer.still_fresh() {
            return Err(CHANGED.into());
        }
        Ok(())
    })
}

pub(crate) fn disarm(root: &Path, offer: &Offer, request: Option<Uuid>) -> R<()> {
    let mut box_guard = Mailbox::open(root, &offer.scope.project_id, false)?.ok_or(CHANGED)?;
    let mut row = box_guard
        .load()?
        .filter(|r| &r.offer == offer)
        .ok_or(CHANGED)?;
    row.phase = match (row.phase, request) {
        (Phase::Offered, None) => Phase::Disarmed { request: None },
        (Phase::Pending { request }, None) => Phase::Disarmed {
            request: Some(request),
        },
        (Phase::Pending { request }, Some(id)) if id == request && offer.still_fresh() => {
            Phase::Declined { request }
        }
        _ => return Err(CHANGED.into()),
    };
    box_guard.write(&row)
}
