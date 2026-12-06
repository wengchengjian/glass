//! Deterministic tenant decoy rows (canaries) for offline leak attribution.
//!
//! A canary replaces a real row in the tenant's page with a plausible clone whose
//! `product_id`/price form a unique fingerprint. Positions depend on
//! `(tenant, day, filter_hash, page)` so refreshes are stable; the fingerprint is
//! persisted for offline comparison when leaked listings appear elsewhere.

use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// One injected canary row plus the fingerprint to persist.
#[derive(Debug, Clone)]
pub struct CanaryRecord {
    /// Unique fingerprint (`canary:<tenant>:<ordinal>:<nonce>`).
    pub fingerprint: String,
    /// The response row after mutation.
    pub payload: Value,
}

fn hmac_bytes(secret: &str, message: &str) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn digest_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut buf = [0u8; 8];
    for (index, slot) in buf.iter_mut().enumerate() {
        *slot = bytes.get(offset + index).copied().unwrap_or(0);
    }
    u64::from_be_bytes(buf)
}

fn round_cents(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Injects up to `count` canaries into `items` (replacing rows in place).
///
/// Returns the records to persist; disabled when `count == 0`, the page is empty,
/// or the secret is empty.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn inject(
    items: &mut [Value],
    tenant_id: i64,
    day: &str,
    filter_hash: &str,
    page: u32,
    count: usize,
    min_price: Option<f64>,
    max_price: Option<f64>,
    secret: &str,
) -> Vec<CanaryRecord> {
    if count == 0 || items.is_empty() || secret.is_empty() {
        return Vec::new();
    }
    let wanted = count.min(items.len());
    let mut positions: Vec<usize> = Vec::with_capacity(wanted);
    let mut cursor = 0u64;
    while positions.len() < wanted && cursor < 128 {
        let digest = hmac_bytes(
            secret,
            &format!("{tenant_id}|{day}|{filter_hash}|{page}|{cursor}"),
        );
        let index = (digest_u64(&digest, 0) as usize) % items.len();
        if !positions.contains(&index) {
            positions.push(index);
        }
        cursor += 1;
    }

    let mut records = Vec::with_capacity(positions.len());
    for (ordinal, &index) in positions.iter().enumerate() {
        let mut row = items[index].clone();
        let Some(obj) = row.as_object_mut() else {
            continue;
        };
        let digest = hmac_bytes(
            secret,
            &format!("{tenant_id}|{day}|{filter_hash}|{page}|canary|{ordinal}"),
        );
        let nonce = hex::encode(&digest[..8]);
        let fingerprint = format!("canary:{tenant_id}:{ordinal}:{nonce}");
        let base = obj.get("price").and_then(Value::as_f64).unwrap_or(0.0);
        // 1%-5% above the replaced row, clamped into the active filter bounds.
        let bump = 1.0 + f64::from((digest_u64(&digest, 8) % 400) as u32) / 10_000.0;
        let mut price = round_cents(base * bump);
        if let Some(min) = min_price {
            price = price.max(min);
        }
        if let Some(max) = max_price {
            price = price.min(max);
        }
        if (price - base).abs() < f64::EPSILON {
            price = round_cents(price + 0.01);
        }
        obj.insert("product_id".to_owned(), json!(format!("canary-{nonce}")));
        obj.insert("price".to_owned(), json!(price));
        obj.insert("first_seen_at".to_owned(), json!(format!("{day} 00:00:00")));
        items[index] = row.clone();
        records.push(CanaryRecord {
            fingerprint,
            payload: row,
        });
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Vec<Value> {
        (0..20)
            .map(|id| {
                json!({
                    "id": id,
                    "price": 100.0 + f64::from(id),
                    "product_id": format!("real-{id}"),
                    "first_seen_at": "2026-11-30 10:00:00"
                })
            })
            .collect()
    }

    #[test]
    fn canaries_are_deterministic_per_tenant_and_day() {
        let mut first = page();
        let records_a = inject(&mut first, 7, "2026-12-01", "f", 1, 3, None, None, "s");
        assert_eq!(records_a.len(), 3);
        assert!(records_a.iter().all(|record| {
            record.payload["product_id"]
                .as_str()
                .unwrap()
                .starts_with("canary-")
        }));
        let mut again = page();
        let records_b = inject(&mut again, 7, "2026-12-01", "f", 1, 3, None, None, "s");
        assert_eq!(first, again, "same tenant/day/filter/page is stable");
        assert_eq!(records_a[0].fingerprint, records_b[0].fingerprint);

        let mut other = page();
        let records_c = inject(&mut other, 8, "2026-12-01", "f", 1, 3, None, None, "s");
        assert_ne!(
            first
                .iter()
                .map(|row| row["product_id"].clone())
                .collect::<Vec<_>>(),
            other
                .iter()
                .map(|row| row["product_id"].clone())
                .collect::<Vec<_>>(),
            "different tenants get different canaries"
        );
        assert_ne!(records_a[0].fingerprint, records_c[0].fingerprint);
    }

    #[test]
    fn canaries_respect_price_bounds_and_disable_cleanly() {
        let mut items = page();
        let records = inject(
            &mut items,
            7,
            "2026-12-01",
            "f",
            2,
            3,
            Some(100.0),
            Some(120.0),
            "s",
        );
        assert_eq!(records.len(), 3);
        for record in records {
            let price = record.payload["price"].as_f64().unwrap();
            assert!((100.0..=120.0).contains(&price));
        }
        let mut untouched = page();
        let before = untouched.clone();
        assert!(inject(&mut untouched, 7, "2026-12-01", "f", 1, 0, None, None, "s").is_empty());
        assert_eq!(untouched, before);
    }
}
