//! Demo marketplace API tests: catalog-derived reads, valuation, filters, favorites.

use axum::http::StatusCode;
use glass_core::db_sea::{SeaAccountUpsert, SeaDetailUpsert};

use crate::common::TestClient;

async fn seed_listing(
    c: &TestClient,
    product_id: &str,
    level: f64,
    rarity: f64,
    price: f64,
) -> i64 {
    let id = c
        .state
        .catalog
        .upsert_account(&SeaAccountUpsert {
            source: "demo-market".to_owned(),
            game_id: "1".to_owned(),
            product_id: product_id.to_owned(),
            title: Some(format!("Demo listing {product_id}")),
            price: Some(price),
            raw_data: format!(
                r#"{{"product_id":"{product_id}","title":"Demo listing {product_id}","price":{price},"status":"active"}}"#
            ),
            tags: Some("featured".to_owned()),
        })
        .await
        .expect("seed listing");
    c.state
        .catalog
        .upsert_detail(&SeaDetailUpsert {
            account_id: id,
            parsed_data: format!(
                r#"{{"game_id":"demo","title":"Demo listing {product_id}","price":{price},"attributes":{{"level":{level},"rarity":{rarity}}},"tags":["featured"],"active":true}}"#
            ),
            tags: Some("featured".to_owned()),
        })
        .await
        .expect("seed detail");
    id
}

#[tokio::test]
async fn demo_accounts_valuation_and_favorites_roundtrip() {
    let mut c = TestClient::new().await;
    c.bootstrap_admin("admin", "password123").await;
    let id = seed_listing(&c, "1001", 60.0, 5.0, 1000.0).await;

    let (status, mappings) = c.get_json("/api/mappings").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mappings["sources"]["demo-market"], "Demo Market");
    assert!(mappings["games"]["Demo Game"]["demo-market"].is_string());

    let (status, accounts) = c
        .get_json("/api/accounts?page=1&size=20&game_name=Demo%20Game")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accounts["total"], 1);
    let item = &accounts["items"][0];
    assert_eq!(item["id"], id);
    assert_eq!(item["summary"]["level"], 60.0);
    assert_eq!(item["tags"][0], "featured");
    assert!(item["predicted_price"].as_f64().unwrap_or(0.0) > 0.0);

    let (status, valuation) = c.get_json(&format!("/api/accounts/{id}/valuation")).await;
    assert_eq!(status, StatusCode::OK);
    let fair = valuation["fair_p50"].as_f64().expect("fair value");
    assert!((fair - 1650.0).abs() < 1e-6);
    assert_eq!(valuation["engine"], "demo");
    assert!(!valuation["components"].as_array().unwrap().is_empty());

    let (status, comparables) = c.get_json(&format!("/api/accounts/{id}/comparables")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(comparables["account_id"], id);

    let (status, _) = c
        .post_json_body(&format!("/api/favorites/{id}"), serde_json::json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, favorites) = c.get_json("/api/accounts?favorite=1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(favorites["total"], 1);
    let (status, _) = c.delete_json(&format!("/api/favorites/{id}")).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn demo_bargains_market_and_trend_are_catalog_derived() {
    let mut c = TestClient::new().await;
    c.bootstrap_admin("admin", "password123").await;
    seed_listing(&c, "2001", 20.0, 2.0, 500.0).await;
    seed_listing(&c, "2002", 80.0, 5.0, 2000.0).await;
    seed_listing(&c, "2003", 50.0, 4.0, 1500.0).await;

    let (status, bargains) = c
        .get_json("/api/games/Demo%20Game/bargains?limit=20&min_price=0")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bargains["game"], "Demo Game");
    assert_eq!(bargains["sample_pool"], 3);
    let items = bargains["items"].as_array().expect("items");
    assert_eq!(items.len(), 3);
    assert!(items[0]["score"].as_f64().unwrap() >= items[1]["score"].as_f64().unwrap());
    assert!(
        items
            .iter()
            .all(|item| item["fair_p50"].as_f64().unwrap() > 0.0)
    );

    let (status, filtered) = c
        .get_json("/api/games/Demo%20Game/bargains?min_price=1000&max_price=2500")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(filtered["items"].as_array().unwrap().len(), 2);

    let (status, market) = c.get_json("/api/games/Demo%20Game/market?days=30").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(market["days"], 30);
    assert_eq!(market["daily"].as_array().unwrap().len(), 30);
    assert_eq!(market["bands"].as_array().unwrap().len(), 30);
    assert!(
        market["daily"]
            .as_array()
            .unwrap()
            .iter()
            .any(|day| day["new_count"].as_u64().unwrap_or(0) > 0)
    );

    let (status, trend) = c
        .get_json("/api/games/Demo%20Game/price-trend?days=30")
        .await;
    assert_eq!(status, StatusCode::OK);
    let points = trend["items"].as_array().expect("trend items");
    assert!(!points.is_empty());
    assert!(
        points
            .iter()
            .all(|point| point["n"].as_u64().unwrap_or(0) > 0)
    );
}

#[tokio::test]
async fn demo_bargains_honors_filter_conditions() {
    let mut c = TestClient::new().await;
    c.bootstrap_admin("admin", "password123").await;
    seed_listing(&c, "3001", 10.0, 1.0, 400.0).await;
    seed_listing(&c, "3002", 90.0, 5.0, 3000.0).await;

    let filters = serde_json::json!({
        "mode": "all",
        "conditions": [{ "field": "level", "op": ">=", "value": "50" }]
    });
    let uri = format!(
        "/api/games/Demo%20Game/bargains?filters={}",
        urlencoding(&filters.to_string())
    );
    let (status, bargains) = c.get_json(&uri).await;
    assert_eq!(status, StatusCode::OK);
    let items = bargains["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["product_id"], "3002");
}

fn urlencoding(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 3);
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
