#![cfg(feature = "db-sea")]

//! Phase 1 dual-backend smoke: migrate, insert, read back on SQLite and PostgreSQL.

use glass_core::db_sea::{
    SeaAccountUpsert, SeaCatalog, SeaCrawlSourceRow, SeaCrawlTargetRow, SeaDbError,
    SeaDetailUpsert, connect,
};
use glass_db_migration::entity::catalog::{
    backfill_jobs, backfill_seen, crawl_sources, crawl_targets, credentials, host_tokens,
    invite_codes, invite_redemptions, listings, price_snapshots, settings, tenant_canaries,
    user_devices, users,
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::NotSet, ConnectionTrait, Database, DatabaseConnection,
    DbBackend, Set, Statement,
};

async fn insert_account(db: &DatabaseConnection, source: &str, product_id: &str) {
    let row = listings::ActiveModel {
        id: NotSet,
        source: Set(source.to_owned()),
        source_game_id: Set("demo".to_owned()),
        game_slug: Set("demo".to_owned()),
        product_id: Set(product_id.to_owned()),
        title: Set(Some("Sample listing".to_owned())),
        price: Set(Some(42.0)),
        list_raw: Set("{}".to_owned()),
        title_tags: Set(None),
        void_hunter_count: Set(Some(0)),
        encrypted_tapes: Set(None),
        polychrome: Set(None),
        void_gold: Set(None),
        is_active: Set(Some(1)),
        sold_status: Set(None),
        inactive_at: Set(None),
        first_price: Set(Some(42.0)),
        last_checked_at: Set(None),
        last_seen_at: Set(Some("2026-12-05 00:00:00".to_owned())),
        first_seen_at: Set(Some("2026-12-05 00:00:00".to_owned())),
        detail_retry_after: Set(None),
        check_retry_after: Set(None),
        is_low_value: Set(Some(0)),
    };
    row.insert(db).await.expect("insert account");
}

async fn seed_admin(db: &DatabaseConnection) {
    users::ActiveModel {
        id: NotSet,
        username: Set("alice".to_owned()),
        display_name: Set("Alice".to_owned()),
        password_hash: Set("hash-alice".to_owned()),
        role: Set("admin".to_owned()),
        is_active: Set(1),
        invited_by: Set(None),
        invite_code: Set(None),
        token_version: Set(1),
        created_at: Set("2026-12-05 00:00:00".to_owned()),
        last_login_at: Set(Some("2026-12-05 00:00:00".to_owned())),
        totp_secret_enc: Set(Some("enc-secret".to_owned())),
        totp_enabled: Set(1),
        totp_last_step: Set(Some(42)),
    }
    .insert(db)
    .await
    .expect("insert alice");
    users::ActiveModel {
        id: NotSet,
        username: Set("carol".to_owned()),
        display_name: Set("Carol".to_owned()),
        password_hash: Set("hash-carol".to_owned()),
        role: Set("member".to_owned()),
        is_active: Set(1),
        invited_by: Set(Some(1)),
        invite_code: Set(Some("CODE1".to_owned())),
        token_version: Set(1),
        created_at: Set("2026-12-05 00:00:00".to_owned()),
        last_login_at: Set(None),
        totp_secret_enc: Set(None),
        totp_enabled: Set(0),
        totp_last_step: Set(None),
    }
    .insert(db)
    .await
    .expect("insert carol");
    invite_codes::ActiveModel {
        code: Set("CODE1".to_owned()),
        role: Set("vip".to_owned()),
        max_uses: Set(5),
        used_count: Set(1),
        expires_at: Set(None),
        note: Set("first".to_owned()),
        created_by: Set(1),
        created_at: Set("2026-12-05 00:00:00".to_owned()),
        revoked_at: Set(None),
    }
    .insert(db)
    .await
    .expect("insert invite");
    invite_redemptions::ActiveModel {
        id: NotSet,
        code: Set("CODE1".to_owned()),
        user_id: Set(2),
        username: Set("carol".to_owned()),
        used_at: Set("2026-12-05 00:00:00".to_owned()),
    }
    .insert(db)
    .await
    .expect("insert redemption");
    credentials::ActiveModel {
        credential_id: Set("cred-1".to_owned()),
        source: Set("demo-market".to_owned()),
        ciphertext: Set("ct-1".to_owned()),
        version: Set(1),
        created_at: Set("2026-12-05 00:00:00".to_owned()),
        updated_at: Set("2026-12-05 00:00:00".to_owned()),
    }
    .insert(db)
    .await
    .expect("insert credential");
    crawl_sources::ActiveModel {
        source: Set("demo-market".to_owned()),
        name: Set("Demo Market".to_owned()),
        enabled: Set(1),
        platform: Set(String::new()),
        credential_id: Set("cred-1".to_owned()),
        require_proxy: Set(1),
        seeded_at: Set(None),
        updated_at: Set(None),
        rate_ms: Set(150),
        lease_per_worker: Set(1),
        adaptive_mode: Set("observe".to_owned()),
        adaptive_target_block_rate: Set(0.01),
        adaptive_ceiling_interval_ms: Set(None),
    }
    .insert(db)
    .await
    .expect("insert crawl source");
    crawl_targets::ActiveModel {
        source: Set("demo-market".to_owned()),
        game_id: Set("demo".to_owned()),
        platform: Set(String::new()),
        enabled: Set(1),
        mode: Set("forward".to_owned()),
        backfill_generation: Set(0),
        updated_at: Set(None),
    }
    .insert(db)
    .await
    .expect("insert crawl target");
    backfill_jobs::ActiveModel {
        source: Set("demo-market".to_owned()),
        game_id: Set("demo".to_owned()),
        platform: Set(String::new()),
        status: Set("running".to_owned()),
        phase: Set("list".to_owned()),
        page: Set(1),
        pages_done: Set(0),
        new_accounts: Set(0),
        skipped: Set(0),
        remaining_json: Set("[]".to_owned()),
        generation: Set(3),
        consecutive_wrap_pages: Set(0),
        last_reason: Set(None),
        last_error: Set(None),
        updated_at: Set("2026-12-05 00:00:00".to_owned()),
    }
    .insert(db)
    .await
    .expect("insert backfill job");
    backfill_seen::ActiveModel {
        source: Set("demo-market".to_owned()),
        game_id: Set("demo".to_owned()),
        platform: Set(String::new()),
        generation: Set(3),
        page: Set(1),
        product_id: Set("p1".to_owned()),
    }
    .insert(db)
    .await
    .expect("insert backfill seen");
    settings::ActiveModel {
        key: Set("theme".to_owned()),
        value: Set("dark".to_owned()),
    }
    .insert(db)
    .await
    .expect("insert setting");
    user_devices::ActiveModel {
        id: NotSet,
        user_id: Set(1),
        device_id_hash: Set("device-hash".to_owned()),
        label: Set("Phone".to_owned()),
        user_agent: Set("UA".to_owned()),
        created_at: Set("2026-12-05 00:00:00".to_owned()),
        last_seen_at: Set("2026-12-05 00:00:00".to_owned()),
        revoked_at: Set(None),
    }
    .insert(db)
    .await
    .expect("insert device");
    host_tokens::ActiveModel {
        id: NotSet,
        host_id: Set("host-1".to_owned()),
        token_hash: Set("token-hash".to_owned()),
        scopes: Set("host:self".to_owned()),
        created_at: Set("2026-12-05 00:00:00".to_owned()),
        revoked_at: Set(None),
    }
    .insert(db)
    .await
    .expect("insert host token");
    tenant_canaries::ActiveModel {
        id: NotSet,
        tenant_id: Set(1),
        day: Set("2026-12-05".to_owned()),
        fingerprint: Set("fp-1".to_owned()),
        payload: Set("{}".to_owned()),
        created_at: Set("2026-12-05 00:00:00".to_owned()),
    }
    .insert(db)
    .await
    .expect("insert canary");
    for (price, observed) in [
        (100.0, "2026-12-04 00:00:00"),
        (110.0, "2026-12-05 00:00:00"),
    ] {
        price_snapshots::ActiveModel {
            id: NotSet,
            source: Set("smoke".to_owned()),
            product_id: Set("p-1".to_owned()),
            price: Set(price),
            observed_at: Set(observed.to_owned()),
        }
        .insert(db)
        .await
        .expect("insert price snapshot");
    }
}

async fn assert_admin_reads(db: &SeaCatalog) {
    let alice = db
        .get_user_by_username("alice")
        .await
        .expect("alice")
        .expect("alice exists");
    assert_eq!(alice.id, 1);
    assert_eq!(alice.role, "admin");
    assert!(alice.totp_enabled);
    assert_eq!(
        db.get_user_totp(1).await.expect("totp"),
        Some(("enc-secret".to_owned(), true, Some(42)))
    );
    assert_eq!(
        db.get_password_hash(1).await.expect("password hash"),
        Some("hash-alice".to_owned())
    );
    assert_eq!(db.count_users().await.expect("user count"), 2);

    let credential = db
        .get_credential("cred-1")
        .await
        .expect("credential")
        .expect("credential exists");
    assert_eq!(credential.version, 1);
    assert_eq!(db.list_credentials().await.expect("credentials").len(), 1);

    let targets = db.list_crawl_targets().await.expect("targets");
    assert_eq!(targets.len(), 1);
    assert!(targets[0].enabled);
    let sources = db.list_crawl_sources().await.expect("sources");
    assert_eq!(sources.len(), 1);
    assert!(sources[0].require_proxy);
    assert_eq!(sources[0].rate_ms, 150);
    let job = db
        .get_backfill_job("demo-market", "demo", "")
        .await
        .expect("job")
        .expect("job exists");
    assert_eq!(job.generation, 3);
    assert_eq!(job.status, "running");

    assert_eq!(
        db.get_setting("theme").await.expect("setting"),
        Some("dark".to_owned())
    );

    let devices = db.list_user_devices(1).await.expect("devices");
    assert_eq!(devices.len(), 1);
    assert_eq!(
        db.find_active_user_device(1, "device-hash")
            .await
            .expect("active device"),
        Some(1)
    );
    assert_eq!(
        db.count_active_user_devices(1).await.expect("device count"),
        1
    );
    assert_eq!(
        db.count_tenant_canaries(1, "2026-12-05")
            .await
            .expect("canaries"),
        1
    );
    assert_eq!(
        db.list_host_tokens(Some("host-1"))
            .await
            .expect("tokens")
            .len(),
        1
    );
    let prior = db
        .prior_seen_product_ids(
            "demo-market",
            "demo",
            "",
            3,
            2,
            &["p1".to_owned(), "p9".to_owned()],
        )
        .await
        .expect("prior seen");
    assert_eq!(prior, std::collections::HashSet::from(["p1".to_owned()]));
    let existing = db
        .existing_product_ids("smoke", &["p-1".to_owned(), "nope".to_owned()])
        .await
        .expect("existing");
    assert_eq!(
        existing,
        std::collections::HashSet::from(["p-1".to_owned()])
    );
    let pending = db
        .detail_pending_ids("smoke", &["p-1".to_owned()])
        .await
        .expect("pending");
    assert_eq!(pending, std::collections::HashSet::from(["p-1".to_owned()]));

    let (invites, total) = db
        .list_invite_codes(None, Some("CODE"), 10, 0)
        .await
        .expect("invites");
    assert_eq!(total, 1);
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].code, "CODE1");
    assert_eq!(invites[0].status, "active");
    assert_eq!(invites[0].creator_name.as_deref(), Some("alice"));
    assert_eq!(invites[0].redeemed_by, vec!["carol".to_owned()]);
    let (expired, total) = db
        .list_invite_codes(Some("expired"), None, 10, 0)
        .await
        .expect("expired invites");
    assert_eq!(total, 0);
    assert!(expired.is_empty());

    let (roster, total) = db
        .list_admin_users(None, None, None, 10, 0)
        .await
        .expect("roster");
    assert_eq!(total, 2);
    assert_eq!(roster.len(), 2);
    assert_eq!(roster[0].username, "alice");
    assert_eq!(roster[1].username, "carol");
    assert_eq!(roster[1].invite_code.as_deref(), Some("CODE1"));
    assert_eq!(roster[1].inviter_name.as_deref(), Some("alice"));
    let (filtered, total) = db
        .list_admin_users(Some("ali"), None, Some(true), 10, 0)
        .await
        .expect("filtered roster");
    assert_eq!(total, 1);
    assert_eq!(filtered[0].username, "alice");
}

async fn assert_extra_reads(db: &SeaCatalog) {
    let snapshots = db
        .list_price_snapshots("smoke", "p-1")
        .await
        .expect("snapshots");
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0], (100.0, "2026-12-04 00:00:00".to_owned()));

    let exported = db
        .export_account_rows(
            Some("smoke"),
            Some("demo"),
            Some("sample"),
            true,
            None,
            None,
        )
        .await
        .expect("export");
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0].product_id, "p-1");
    assert!(exported[0].parsed_data.is_some());

    assert!(
        db.list_missing_detail_products(3650, 10, None)
            .await
            .expect("missing details")
            .is_empty()
    );
    assert_eq!(
        db.list_active_product_ids_by_game("smoke", "demo", "demo", None, None, None, None)
            .await
            .expect("active products"),
        vec!["p-1".to_owned()]
    );
    let stale = db
        .list_stale_active_products("2027-01-01 00:00:00", 3650, 10, None)
        .await
        .expect("stale");
    assert_eq!(
        stale,
        vec![("smoke".to_owned(), "demo".to_owned(), "p-1".to_owned())]
    );
    let token = db
        .find_active_host_token("token-hash")
        .await
        .expect("find token")
        .expect("token exists");
    assert_eq!(token.id, 1);
    assert_eq!(token.host_id, "host-1");
}

fn write_upsert(product_id: &str, price: Option<f64>, title: &str) -> SeaAccountUpsert {
    SeaAccountUpsert {
        source: "w-smoke".to_owned(),
        game_id: "demo".to_owned(),
        product_id: product_id.to_owned(),
        title: Some(title.to_owned()),
        price,
        raw_data: "{}".to_owned(),
        tags: None,
    }
}

fn write_detail(account_id: i64, parsed_data: &str) -> SeaDetailUpsert {
    SeaDetailUpsert {
        account_id,
        parsed_data: parsed_data.to_owned(),
        tags: None,
    }
}

async fn assert_write_roundtrip(db: &SeaCatalog) {
    let id = db
        .upsert_account(&write_upsert("w-1", Some(100.0), "初"))
        .await
        .expect("insert account");
    let same_id = db
        .upsert_account(&write_upsert("w-1", Some(120.0), "改"))
        .await
        .expect("update account");
    assert_eq!(id, same_id);
    let row = db
        .get_account("w-smoke", "w-1")
        .await
        .expect("get account")
        .expect("account exists");
    assert_eq!(row.price, Some(120.0));
    assert_eq!(row.first_price, Some(100.0));
    assert_eq!(row.title.as_deref(), Some("改"));
    assert_eq!(
        db.list_price_snapshots("w-smoke", "w-1")
            .await
            .expect("snapshots")
            .len(),
        2
    );
    db.upsert_account(&write_upsert("w-1", Some(120.0), "改"))
        .await
        .expect("same price");
    assert_eq!(
        db.list_price_snapshots("w-smoke", "w-1")
            .await
            .expect("snapshots")
            .len(),
        2
    );
    let err = db
        .upsert_account(&write_upsert("w-bad", Some(99_999_999.0), "bad"))
        .await
        .expect_err("implausible price");
    assert!(matches!(err, SeaDbError::ImplausiblePrice { .. }));

    let ids = db
        .batch_upsert_accounts(&[
            write_upsert("w-2", Some(50.0), "批一"),
            write_upsert("w-3", Some(999_999.0), "批二"),
        ])
        .await
        .expect("batch upsert");
    assert_eq!(ids.len(), 1);

    db.upsert_detail(&write_detail(id, "{\"a\":1}"))
        .await
        .expect("insert detail");
    db.upsert_detail(&write_detail(id, "{\"a\":2}"))
        .await
        .expect("update detail");
    let business = db
        .valid_detail_counts_since("2000-01-01 00:00:00")
        .await
        .expect("business valid");
    assert_eq!(business.get("w-smoke"), Some(&1));
    let future = db
        .valid_detail_counts_since("2999-01-01 00:00:00")
        .await
        .expect("future cutoff");
    assert!(future.is_empty());

    db.batch_upsert_details(&[write_detail(id, "{\"a\":3}")])
        .await
        .expect("batch details");

    db.defer_detail_retry("w-smoke", &["w-1".to_owned()], Some("2030-01-01 00:00:00"))
        .await
        .expect("defer detail");
    db.defer_check_retry("w-smoke", &["w-1".to_owned()], None)
        .await
        .expect("defer check");
    assert_eq!(
        db.mark_accounts_checked("w-smoke", &["w-1".to_owned()])
            .await
            .expect("marked checked"),
        1
    );
    assert_eq!(
        db.mark_accounts_inactive("w-smoke", &["w-1".to_owned()])
            .await
            .expect("marked inactive"),
        1
    );
    assert!(
        !db.get_account("w-smoke", "w-1")
            .await
            .expect("get inactive")
            .expect("inactive exists")
            .is_active
    );

    let user_id = db
        .create_user("writer", "Writer", "hash-1", "member")
        .await
        .expect("create user");
    assert_eq!(
        db.update_password_hash(user_id, "hash-2")
            .await
            .expect("password"),
        1
    );
    db.set_user_totp_secret(user_id, "enc-2")
        .await
        .expect("totp secret");
    db.enable_user_totp(user_id, 7).await.expect("enable totp");
    assert_eq!(
        db.get_user_totp(user_id).await.expect("totp"),
        Some(("enc-2".to_owned(), true, Some(7)))
    );
    db.replace_recovery_codes(user_id, &["rc-1".to_owned(), "rc-2".to_owned()])
        .await
        .expect("recovery codes");
    assert!(
        db.consume_recovery_code(user_id, "rc-1")
            .await
            .expect("consume")
    );
    assert!(
        !db.consume_recovery_code(user_id, "rc-1")
            .await
            .expect("reused")
    );
    db.update_user_totp_last_step(user_id, 8)
        .await
        .expect("last step");
    db.set_user_role(user_id, "vip").await.expect("role");
    assert_eq!(db.set_user_active(user_id, false).await.expect("active"), 1);
    db.set_user_last_login(user_id).await.expect("last login");
    db.disable_user_totp(user_id).await.expect("disable totp");
    assert_eq!(db.get_user_totp(user_id).await.expect("totp"), None);

    assert_eq!(
        db.put_credential_cas("cred-w", "demo-market", "c-1", None)
            .await
            .expect("credential insert"),
        1
    );
    assert_eq!(
        db.put_credential_cas("cred-w", "demo-market", "c-2", Some(1))
            .await
            .expect("credential update"),
        2
    );
    assert!(matches!(
        db.put_credential_cas("cred-w", "demo-market", "c-3", Some(1))
            .await
            .expect_err("credential conflict"),
        SeaDbError::CredentialConflict { .. }
    ));

    db.upsert_crawl_source(&SeaCrawlSourceRow {
        source: "w-smoke".to_owned(),
        name: "写测试".to_owned(),
        enabled: true,
        platform: String::new(),
        credential_id: "cred-w".to_owned(),
        require_proxy: false,
        rate_ms: 25,
        lease_per_worker: false,
        updated_at: None,
    })
    .await
    .expect("crawl source");
    db.upsert_crawl_target(&SeaCrawlTargetRow {
        source: "w-smoke".to_owned(),
        game_id: "demo".to_owned(),
        platform: String::new(),
        enabled: true,
        mode: "backfill".to_owned(),
        backfill_generation: 0,
    })
    .await
    .expect("crawl target");

    db.start_backfill_job("w-smoke", "demo", "", 5)
        .await
        .expect("start job");
    let mut job = db
        .get_backfill_job("w-smoke", "demo", "")
        .await
        .expect("job")
        .expect("job exists");
    assert_eq!(job.generation, 5);
    assert_eq!(job.status, "running");
    assert!(
        !db.resume_backfill_job("w-smoke", "demo", "")
            .await
            .expect("resume running")
    );
    job.phase = "details".to_owned();
    assert!(
        db.update_backfill_job(&job, 5, 1)
            .await
            .expect("enter details")
    );
    assert!(
        db.set_backfill_status("w-smoke", "demo", "", &["running"], "paused")
            .await
            .expect("pause")
    );
    assert!(
        db.resume_backfill_job("w-smoke", "demo", "")
            .await
            .expect("resume paused")
    );
    assert!(
        db.set_backfill_status("w-smoke", "demo", "", &["running"], "paused")
            .await
            .expect("pause again")
    );
    assert!(
        db.skip_backfill_detail("w-smoke", "demo", "", "[]", 2, "list")
            .await
            .expect("skip detail")
    );
    let mut job = db
        .get_backfill_job("w-smoke", "demo", "")
        .await
        .expect("job")
        .expect("job exists");
    assert_eq!(job.skipped, 1);
    assert_eq!(job.page, 2);
    job.status = "completed".to_owned();
    job.last_reason = Some("done".to_owned());
    assert!(
        db.update_backfill_job(&job, 5, 2)
            .await
            .expect("update job")
    );
    assert_eq!(
        db.next_backfill_generation("w-smoke", "demo", "")
            .await
            .expect("generation"),
        6
    );
    db.record_backfill_seen("w-smoke", "demo", "", 6, 1, &["w-1".to_owned()])
        .await
        .expect("record seen");
    assert_eq!(
        db.prior_seen_product_ids("w-smoke", "demo", "", 6, 2, &["w-1".to_owned()])
            .await
            .expect("prior seen")
            .len(),
        1
    );
    db.clear_backfill_seen("w-smoke", "demo", "", 7)
        .await
        .expect("clear seen");
    assert!(
        db.prior_seen_product_ids("w-smoke", "demo", "", 6, 2, &["w-1".to_owned()])
            .await
            .expect("prior seen after clear")
            .is_empty()
    );
    assert_eq!(
        db.delete_crawl_target("w-smoke", "demo")
            .await
            .expect("delete target"),
        1
    );
    db.start_backfill_job("w-smoke", "demo", "", 8)
        .await
        .expect("job without target");
    db.start_backfill_job("w-smoke", "demo", "", 8)
        .await
        .expect("restart existing job");
    let job = db
        .get_backfill_job("w-smoke", "demo", "")
        .await
        .expect("job")
        .expect("job exists");
    assert_eq!(job.generation, 8);
    assert_eq!(job.page, 1);
    assert_eq!(job.skipped, 0);

    let seeded = db
        .seed_crawl_targets_from_registry(false)
        .await
        .expect("seed registry");
    assert!(seeded >= 1, "registry seeding inserts at least one target");
    assert_eq!(
        db.seed_crawl_targets_from_registry(false)
            .await
            .expect("seed registry again"),
        0
    );

    let device_one = db
        .upsert_user_device(user_id, "dev-1", "Phone", "UA")
        .await
        .expect("device one");
    let device_same = db
        .upsert_user_device(user_id, "dev-1", "Phone 2", "UA 2")
        .await
        .expect("device upsert");
    assert_eq!(device_one, device_same);
    db.upsert_user_device(user_id, "dev-2", "Tablet", "UA")
        .await
        .expect("device two");
    db.touch_user_device(device_one)
        .await
        .expect("touch device");
    assert_eq!(
        db.revoke_oldest_user_device(user_id)
            .await
            .expect("revoke oldest"),
        Some(device_one)
    );
    assert_eq!(
        db.revoke_user_device(user_id, device_same)
            .await
            .expect("revoke device"),
        0
    );
    let revived = db
        .upsert_user_device(user_id, "dev-1", "Phone", "UA")
        .await
        .expect("revive device");
    assert_eq!(revived, device_one);
    assert_eq!(
        db.revoke_user_device(user_id, revived)
            .await
            .expect("revoke revived"),
        1
    );

    db.insert_tenant_canary(2, "2026-12-05", "fp-w", "{}")
        .await
        .expect("canary");
    db.insert_tenant_canary(2, "2026-12-05", "fp-w", "{}")
        .await
        .expect("duplicate canary");
    assert_eq!(
        db.count_tenant_canaries(2, "2026-12-05")
            .await
            .expect("canary count"),
        1
    );

    db.create_invite_code("WCODE", "member", 2, None, "write", user_id)
        .await
        .expect("invite");
    let (dave, role) = db
        .redeem_invite_and_create_user("WCODE", "dave", "Dave", "hash")
        .await
        .expect("redeem")
        .expect("redeem valid");
    assert!(dave > user_id);
    assert_eq!(role, "member");
    assert!(
        db.redeem_invite_and_create_user("WCODE", "dave-2", "Dave 2", "hash")
            .await
            .expect("redeem second")
            .is_some()
    );
    assert!(
        db.redeem_invite_and_create_user("WCODE", "dave-3", "Dave 3", "hash")
            .await
            .expect("redeem exhausted")
            .is_none()
    );
    assert!(db.revoke_invite_code("WCODE").await.expect("revoke invite"));
    assert!(!db.revoke_invite_code("WCODE").await.expect("revoke again"));
    assert!(db.delete_invite_code("WCODE").await.expect("delete invite"));

    let token = db
        .create_host_token("w-host", "w-token", "host:self")
        .await
        .expect("host token");
    assert!(
        db.find_active_host_token("w-token")
            .await
            .expect("find token")
            .is_some()
    );
    assert_eq!(db.revoke_host_token(token).await.expect("revoke token"), 1);
    assert!(
        db.find_active_host_token("w-token")
            .await
            .expect("find revoked")
            .is_none()
    );

    db.set_setting("w-key", "w-value")
        .await
        .expect("set setting");
    assert_eq!(
        db.get_setting("w-key").await.expect("get setting"),
        Some("w-value".to_owned())
    );

    assert_eq!(
        db.mark_implausible_prices_inactive(10_000_000.0)
            .await
            .expect("implausible sweep"),
        0
    );
}

async fn assert_catalog_roundtrip(db: &SeaCatalog) {
    // The raw-detail archive table must exist after migration.
    db.connection()
        .execute_unprepared("SELECT 1 FROM listing_raw LIMIT 0")
        .await
        .expect("listing_raw table exists");
    // Detail fingerprints are derived; no account_identities table remains.
    db.connection()
        .execute_unprepared(
            "SELECT listing_id, fingerprint, captured_at FROM listing_details LIMIT 0",
        )
        .await
        .expect("listing_details fingerprint columns exist");
    assert!(
        db.connection()
            .query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT name FROM sqlite_master WHERE name = 'account_identities'".to_owned(),
            ))
            .await
            .expect("sqlite_master")
            .is_empty(),
        "account_identities must be gone"
    );
    insert_account(db.connection(), "smoke", "p-1").await;
    seed_admin(db.connection()).await;
    assert_admin_reads(db).await;
    let row = db
        .get_account("smoke", "p-1")
        .await
        .expect("get_account")
        .expect("account exists");
    assert_eq!(row.source, "smoke");
    assert_eq!(row.product_id, "p-1");
    assert_eq!(row.title.as_deref(), Some("Sample listing"));
    assert_eq!(row.price, Some(42.0));
    assert!(row.is_active);
    assert!(row.id > 0);
    assert!(
        db.get_account("smoke", "missing")
            .await
            .expect("miss")
            .is_none()
    );
    let counts = db.active_counts().await.expect("active counts");
    assert_eq!(counts, vec![("smoke".to_owned(), "demo".to_owned(), 1)]);
    let progress = db.detail_progress(None).await.expect("detail progress");
    assert_eq!(progress.len(), 1);
    assert_eq!(progress[0].source, "smoke");
    assert_eq!(progress[0].active_total, 1);
    assert_eq!(progress[0].detail_done, 0);
    assert_eq!(progress[0].detail_missing, 1);

    let stats = db.catalog_stats(30).await.expect("catalog stats");
    assert_eq!((stats.total, stats.active, stats.sold), (1, 1, 0));
    assert_eq!(stats.by_source.len(), 1);
    assert_eq!(stats.trend.len(), 1);

    // The windowed new-account timeline must include the freshly inserted row and
    // preserve its source breakdown.
    let now = glass_core::db::utc_now_str();
    db.connection()
        .execute_unprepared(&format!(
            "UPDATE listings SET first_seen_at = '{now}' WHERE product_id = 'p-1'"
        ))
        .await
        .expect("touch first_seen_at");
    let timeline = db
        .new_accounts_timeline(60)
        .await
        .expect("new accounts timeline");
    assert!(!timeline.is_empty());
    let total: u64 = timeline.iter().map(|bucket| bucket.count).sum();
    assert_eq!(total, 1);
    let active = timeline
        .iter()
        .find(|bucket| bucket.count > 0)
        .expect("bucket holds the account");
    assert_eq!(active.by_source.get("smoke"), Some(&1));
    // Restore the fixture timestamp for the downstream read assertions.
    db.connection()
        .execute_unprepared(
            "UPDATE listings SET first_seen_at = '2026-12-05 00:00:00' WHERE product_id = 'p-1'",
        )
        .await
        .expect("restore first_seen_at");

    db.connection()
        .execute_unprepared(
            "INSERT INTO listing_details(
                listing_id, parsed_data, features, detail_tags,
                value, score, value_ratio, computed_at
             ) VALUES (1,
                       '{\"level\":60,\"rarity\":5}',
                       '{}', NULL, 100.0, 1.0, 2.0, '2026-12-05 00:00:00')",
        )
        .await
        .expect("insert detail");
    assert_extra_reads(db).await;
    assert_write_roundtrip(db).await;
}

async fn assert_runtime_schema(db: &DatabaseConnection) {
    glass_db_migration::migrate_runtime(db)
        .await
        .expect("migrate runtime");
    let backend = db.get_database_backend();
    db.query_all_raw(Statement::from_string(
        backend,
        "SELECT 1 FROM tasks LIMIT 0",
    ))
    .await
    .expect("tasks table exists");
}

#[tokio::test]
async fn sqlite_roundtrip() {
    let catalog = SeaCatalog::open("sqlite::memory:")
        .await
        .expect("open sqlite catalog");
    catalog.migrate().await.expect("migrate sqlite catalog");
    let rows = catalog
        .connection()
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT name FROM sqlite_master WHERE name IN ('idx_listings_active_last_seen_id', 'listings_fts')",
        ))
        .await
        .expect("sqlite_master");
    assert_eq!(rows.len(), 2, "dashboard index and FTS table must exist");
    assert_catalog_roundtrip(&catalog).await;

    let runtime = connect("sqlite::memory:")
        .await
        .expect("open sqlite runtime");
    assert_runtime_schema(&runtime).await;
}

#[tokio::test]
async fn sqlite_backup_roundtrip() {
    let unique = format!(
        "{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let source = std::env::temp_dir().join(format!("glass-sea-source-{unique}.db"));
    let target = std::env::temp_dir().join(format!("glass-sea-backup-{unique}.db"));

    let memory = SeaCatalog::open_in_memory()
        .await
        .expect("open in-memory catalog");
    let err = memory
        .backup_to(&target)
        .await
        .expect_err("in-memory backup must fail loudly");
    assert!(matches!(err, SeaDbError::Backup(_)), "{err:?}");

    let catalog = SeaCatalog::open(source.to_str().expect("utf8 temp path"))
        .await
        .expect("open sqlite catalog");
    catalog.migrate().await.expect("migrate sqlite catalog");
    assert_catalog_roundtrip(&catalog).await;

    catalog
        .backup_to(&target)
        .await
        .expect("backup sqlite catalog");
    let backup = SeaCatalog::open(target.to_str().expect("utf8 temp path"))
        .await
        .expect("open backup catalog");
    let original = catalog.catalog_stats(30).await.expect("original stats");
    let restored = backup.catalog_stats(30).await.expect("backup stats");
    assert_eq!(
        (original.total, original.active, original.sold),
        (restored.total, restored.active, restored.sold)
    );
    assert_eq!(
        catalog.active_counts().await.expect("original counts"),
        backup.active_counts().await.expect("backup counts")
    );

    let existing = catalog
        .backup_to(&target)
        .await
        .expect_err("second backup must refuse existing target");
    assert!(matches!(existing, SeaDbError::Backup(_)), "{existing:?}");
    catalog
        .connection()
        .clone()
        .close()
        .await
        .expect("close catalog");
    backup
        .connection()
        .clone()
        .close()
        .await
        .expect("close backup");
    std::fs::remove_file(&target).expect("remove backup file");
    std::fs::remove_file(&source).expect("remove source file");
}

#[tokio::test]
async fn postgres_roundtrip() {
    let Ok(base) = std::env::var("GLASS_TEST_PG_URL") else {
        eprintln!("GLASS_TEST_PG_URL not set; skipping PostgreSQL roundtrip");
        return;
    };
    let mut url = url::Url::parse(&base).expect("valid GLASS_TEST_PG_URL");
    let suffix = format!(
        "{}_{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let catalog_db = format!("glass_sea_cat_{suffix}");
    let runtime_db = format!("glass_sea_run_{suffix}");

    let mut admin_url = url.clone();
    admin_url.set_path("/postgres");
    let admin = Database::connect(admin_url.to_string())
        .await
        .expect("connect postgres admin");
    for name in [&catalog_db, &runtime_db] {
        admin
            .execute_unprepared(&format!("CREATE DATABASE \"{name}\""))
            .await
            .expect("create test database");
    }

    url.set_path(&format!("/{catalog_db}"));
    let result = async {
        let catalog = SeaCatalog::open(url.as_str())
            .await
            .expect("open postgres catalog");
        catalog.migrate().await.expect("migrate postgres catalog");
        assert_catalog_roundtrip(&catalog).await;

        let mut runtime_url = url.clone();
        runtime_url.set_path(&format!("/{runtime_db}"));
        let runtime = connect(runtime_url.as_str())
            .await
            .expect("open postgres runtime");
        assert_runtime_schema(&runtime).await;
    }
    .await;

    for name in [&catalog_db, &runtime_db] {
        admin
            .execute_unprepared(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
            .await
            .expect("drop test database");
    }
    result
}

#[tokio::test]
async fn sqlite_open_creates_missing_parent_directory() {
    let unique = format!(
        "{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let dir = std::env::temp_dir().join(format!("glass-sea-parent-{unique}"));
    let db = dir.join("nested").join("catalog.db");
    let catalog = SeaCatalog::open(db.to_str().expect("utf8 temp path"))
        .await
        .expect("open with missing parent");
    catalog.migrate().await.expect("migrate");
    assert!(
        db.exists(),
        "the database file is created under a new directory"
    );
    catalog
        .connection()
        .clone()
        .close()
        .await
        .expect("close catalog");
    std::fs::remove_dir_all(&dir).expect("remove temp dir");
}
