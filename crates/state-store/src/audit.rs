use domain::{AuditEventId, BatchId, OperationId};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Computes the tamper-evident hash for an audit event:
/// hash = HMAC-SHA256(key, prev_hash || sequence || event_type || payload)
pub fn compute_event_hash(
    key: &[u8],
    prev_hash: &str,
    sequence: u64,
    event_type: &str,
    payload: &str,
) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC can take key of any size");
    mac.update(prev_hash.as_bytes());
    mac.update(&sequence.to_be_bytes());
    mac.update(event_type.as_bytes());
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    pub event_id: AuditEventId,
    pub sequence: u64,
    pub operation_id: Option<OperationId>,
    pub batch_id: Option<BatchId>,
    pub event_type: String,
    pub payload_json: String,
    pub prev_hash: String,
    pub hash: String,
    pub created_at: String,
}
