//! `SeaORM` Entity for `listing_details`: latest parsed snapshot per listing.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "listing_details")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    #[sea_orm(unique)]
    pub listing_id: i64,
    #[sea_orm(column_type = "Text")]
    pub parsed_data: String,
    #[sea_orm(column_type = "Text")]
    pub features: String,
    /// Normalized display tags derived from the detail.
    #[sea_orm(column_type = "Text", nullable)]
    pub detail_tags: Option<String>,
    #[sea_orm(column_type = "Double", nullable)]
    pub value: Option<f64>,
    #[sea_orm(column_type = "Double", nullable)]
    pub score: Option<f64>,
    #[sea_orm(column_type = "Double", nullable)]
    pub value_ratio: Option<f64>,
    #[sea_orm(column_type = "Text", nullable)]
    pub computed_at: Option<String>,
    /// SHA-256 account fingerprint derived from stable parsed fields.
    #[sea_orm(column_type = "Text", nullable)]
    pub fingerprint: Option<String>,
    /// Fingerprint schema version.
    pub fingerprint_version: Option<i64>,
    /// Roster-richness confidence (`0` weak, `1` medium, `2` strong).
    pub fingerprint_confidence: Option<i64>,
    /// When this detail snapshot was captured (canonical election key).
    #[sea_orm(column_type = "Text", nullable)]
    pub captured_at: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::listings::Entity",
        from = "Column::ListingId",
        to = "super::listings::Column::Id",
        on_update = "NoAction",
        on_delete = "Cascade"
    )]
    Listings,
}

impl Related<super::listings::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Listings.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
