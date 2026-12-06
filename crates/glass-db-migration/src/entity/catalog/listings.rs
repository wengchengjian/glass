//! `SeaORM` Entity for `listings`: one row per marketplace listing.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "listings")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    #[sea_orm(column_type = "Text")]
    pub source: String,
    /// Platform-specific game id (e.g. demo-exchange `10312`).
    #[sea_orm(column_type = "Text")]
    pub source_game_id: String,
    /// Canonical game slug (e.g. `demo`).
    #[sea_orm(column_type = "Text")]
    pub game_slug: String,
    #[sea_orm(column_type = "Text")]
    pub product_id: String,
    #[sea_orm(column_type = "Text", nullable)]
    pub title: Option<String>,
    #[sea_orm(column_type = "Double", nullable)]
    pub price: Option<f64>,
    /// Raw scraped list payload.
    #[sea_orm(column_type = "Text")]
    pub list_raw: String,
    /// Tags extracted from the listing title.
    #[sea_orm(column_type = "Text", nullable)]
    pub title_tags: Option<String>,
    pub void_hunter_count: Option<i64>,
    pub encrypted_tapes: Option<i64>,
    pub polychrome: Option<i64>,
    pub void_gold: Option<i64>,
    pub is_active: Option<i64>,
    #[sea_orm(column_type = "Text", nullable)]
    pub sold_status: Option<String>,
    #[sea_orm(column_type = "Text", nullable)]
    pub inactive_at: Option<String>,
    #[sea_orm(column_type = "Double", nullable)]
    pub first_price: Option<f64>,
    /// Last status/detail check time.
    #[sea_orm(column_type = "Text", nullable)]
    pub last_checked_at: Option<String>,
    /// Last time the listing was seen in a list crawl.
    #[sea_orm(column_type = "Text", nullable)]
    pub last_seen_at: Option<String>,
    #[sea_orm(column_type = "Text", nullable)]
    pub first_seen_at: Option<String>,
    #[sea_orm(column_type = "Text", nullable)]
    pub detail_retry_after: Option<String>,
    #[sea_orm(column_type = "Text", nullable)]
    pub check_retry_after: Option<String>,
    /// Listing judged low-value from its title (few star characters + low price).
    pub is_low_value: Option<i64>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(has_one = "super::listing_details::Entity")]
    ListingDetails,
    #[sea_orm(has_many = "super::listing_teams::Entity")]
    ListingTeams,
}

impl Related<super::listing_details::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::ListingDetails.def()
    }
}

impl Related<super::listing_teams::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::ListingTeams.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
