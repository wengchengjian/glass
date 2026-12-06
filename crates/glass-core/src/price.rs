//! Listing-price sanity policy shared by every catalog ingestion path.
//!
//! Marketplaces publish sentinel asks (`99,999,999`, `9,999,999`, `999,999`, …) for
//! listings that are not actually for sale. Letting them into `catalog.db` poisons
//! every aggregate, so they are dropped before the row is written.

/// Upper bound (CNY) for a listing to count as real inventory.
///
/// Every ask at this value or above is treated as a placeholder price rather than
/// real inventory.
pub const MAX_LISTING_PRICE: f64 = 500_000.0;

/// Returns `true` when `price` is finite, positive, and within [`MAX_LISTING_PRICE`].
#[must_use]
pub fn is_sane_listing_price(price: f64) -> bool {
    price.is_finite() && price > 0.0 && price <= MAX_LISTING_PRICE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_sentinel_and_non_finite_prices() {
        assert!(is_sane_listing_price(600.0));
        assert!(is_sane_listing_price(MAX_LISTING_PRICE));
        assert!(!is_sane_listing_price(MAX_LISTING_PRICE + 1.0));
        assert!(!is_sane_listing_price(99_999_999.0));
        assert!(!is_sane_listing_price(999_999.0));
        assert!(!is_sane_listing_price(0.0));
        assert!(!is_sane_listing_price(-1.0));
        assert!(!is_sane_listing_price(f64::NAN));
        assert!(!is_sane_listing_price(f64::INFINITY));
    }
}
