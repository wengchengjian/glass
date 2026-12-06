//! Tenant lossless watermarking: deterministic tie-breaker ordering and `_rk` markers.
//!
//! Only rows whose full sort key ties are permuted, so the primary ordering and
//! `LIMIT/OFFSET` pagination semantics stay untouched.

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Short tenant marker embedded in tenant responses (`_rk`).
#[must_use]
pub fn tenant_code(user_id: i64) -> String {
    format!("T{user_id:04}")
}

fn sort_field(token: &str) -> &str {
    let token = token.trim();
    token
        .strip_suffix("_asc")
        .or_else(|| token.strip_suffix("_desc"))
        .unwrap_or(token)
}

fn tie_key(item: &Value, fields: &[&str]) -> Option<Vec<String>> {
    let obj = item.as_object()?;
    let mut key = Vec::with_capacity(fields.len());
    for field in fields {
        let value = obj.get(*field)?;
        key.push(value.to_string());
    }
    Some(key)
}

fn order_hash(secret: &str, tenant_id: i64, date: &str, row_id: i64) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
    mac.update(format!("{tenant_id}|{date}|{row_id}").as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Applies the tenant tie-breaker permutation to one page and injects `_rk`.
///
/// `sort` is the raw `field_dir,field_dir` query string. Items are only reordered when
/// every sort field is present in the JSON; otherwise the page is left untouched.
pub fn apply(items: &mut [Value], sort: Option<&str>, tenant_id: i64, date: &str, secret: &str) {
    let code = tenant_code(tenant_id);
    for item in items.iter_mut() {
        if let Some(obj) = item.as_object_mut() {
            obj.insert("_rk".to_owned(), Value::String(code.clone()));
        }
    }
    let Some(sort) = sort.filter(|_| !secret.is_empty()) else {
        return;
    };
    let fields: Vec<&str> = sort
        .split(',')
        .map(sort_field)
        .filter(|field| !field.is_empty())
        .collect();
    if fields.is_empty() {
        return;
    }
    let keys: Vec<Option<Vec<String>>> = items.iter().map(|item| tie_key(item, &fields)).collect();
    if keys.iter().any(Option::is_none) {
        return;
    }
    let mut start = 0;
    while start < items.len() {
        let mut end = start + 1;
        while end < items.len() && keys[end] == keys[start] {
            end += 1;
        }
        if end - start > 1 {
            let mut group: Vec<usize> = (start..end).collect();
            group.sort_by_key(|&index| {
                let row_id = items[index]
                    .get("id")
                    .and_then(Value::as_i64)
                    .unwrap_or_default();
                order_hash(secret, tenant_id, date, row_id)
            });
            let source: Vec<Value> = group.iter().map(|&index| items[index].clone()).collect();
            for (offset, value) in source.into_iter().enumerate() {
                items[start + offset] = value;
            }
        }
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page() -> Vec<Value> {
        (1..=6)
            .map(|id| {
                json!({
                    "id": id,
                    "price": if id <= 3 { 100 } else { 200 },
                    "created_at": if id <= 3 { "2026-12-01 00:00:00" } else { "2026-12-02 00:00:00" }
                })
            })
            .collect()
    }

    #[test]
    fn tied_rows_are_permuted_stably_per_tenant_and_date() {
        let mut first = page();
        apply(
            &mut first,
            Some("price_asc,created_at_asc"),
            7,
            "2026-12-01",
            "s",
        );
        let mut again = page();
        apply(
            &mut again,
            Some("price_asc,created_at_asc"),
            7,
            "2026-12-01",
            "s",
        );
        assert_eq!(first, again, "same tenant/day is deterministic");

        let mut other = page();
        apply(
            &mut other,
            Some("price_asc,created_at_asc"),
            8,
            "2026-12-01",
            "s",
        );
        assert_ne!(
            first.iter().map(|v| v["id"].clone()).collect::<Vec<_>>(),
            other.iter().map(|v| v["id"].clone()).collect::<Vec<_>>(),
            "different tenants get different tie order"
        );

        // Groups stay inside their primary sort values; main ordering is untouched.
        assert!(first[..3].iter().all(|v| v["price"] == 100));
        assert!(first[3..].iter().all(|v| v["price"] == 200));
        assert_eq!(first[0]["_rk"], "T0007");
    }

    #[test]
    fn unknown_sort_fields_leave_the_page_untouched() {
        let mut items = page();
        apply(&mut items, Some("net_profit_desc"), 7, "2026-12-01", "s");
        let ids: Vec<_> = items.iter().map(|v| v["id"].clone()).collect();
        assert_eq!(
            ids,
            vec![json!(1), json!(2), json!(3), json!(4), json!(5), json!(6)]
        );
    }
}
