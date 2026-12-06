#!/usr/bin/env python3
"""Generate neutral demo fixtures from a catalog database.

Only aggregate *numeric* information is carried over: sampled listing prices and
the active/sold mix. Titles, product ids, tags, and attributes are synthesized;
no source name, game name, raw payload, credential, user, or free text from the
input database is written to the output.

Example:

    python tools/make_demo_fixtures.py \
      --catalog /path/to/catalog.db \
      --out crates/glass-host/fixtures \
      --source old-a=demo-market \
      --source old-b=demo-exchange
"""

from __future__ import annotations

import argparse
import json
import random
import sqlite3
from pathlib import Path


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument("--catalog", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument(
        "--source",
        action="append",
        default=[],
        metavar="OLD=DEMO",
        help="map an input source slug to a demo slug (repeatable)",
    )
    parser.add_argument("--per-source", type=int, default=40)
    parser.add_argument("--sold", type=int, default=5)
    parser.add_argument("--seed", type=int, default=7)
    return parser.parse_args()


def table_columns(db: sqlite3.Connection, table: str) -> set[str]:
    return {row[1] for row in db.execute(f"PRAGMA table_info({table})")}


def pick_prices(
    db: sqlite3.Connection, source: str, active: bool, count: int, rng: random.Random
) -> list[float]:
    columns = table_columns(db, "listings")
    if "price" not in columns:
        raise SystemExit("listings.price is required")
    active_clause = ""
    if "is_active" in columns:
        active_clause = "AND is_active != 0" if active else "AND is_active = 0"
    rows = db.execute(
        f"SELECT price FROM listings WHERE source = ? AND price > 0 "
        f"AND price <= 500000 {active_clause}",
        (source,),
    ).fetchall()
    prices = [round(float(row[0]) / 10.0) * 10 for row in rows]
    if not prices:
        return []
    if len(prices) <= count:
        return prices
    return rng.sample(prices, count)


def make_item(demo_slug: str, product_id: int, price: float, active: bool, rng: random.Random) -> dict:
    label = " ".join(part.capitalize() for part in demo_slug.split("-"))
    level = 1 + min(79, int(price**0.5) % 80)
    rarity = 1 + (product_id + rng.randrange(0, 3)) % 5
    return {
        "product_id": str(product_id),
        "title": f"{label} listing {product_id}",
        "price": float(price),
        "status": "active" if active else "sold",
        "attributes": {"level": level, "rarity": rarity},
        "tags": ["featured"] if price >= 500 else [],
    }


def main() -> None:
    args = parse_args()
    mapping = dict(item.split("=", 1) for item in args.source)
    if not mapping:
        raise SystemExit("at least one --source OLD=DEMO mapping is required")

    rng = random.Random(args.seed)
    db = sqlite3.connect(f"file:{args.catalog}?mode=ro", uri=True)
    try:
        for index, (source, demo_slug) in enumerate(mapping.items()):
            prices = pick_prices(db, source, True, args.per_source, rng)
            sold = pick_prices(db, source, False, args.sold, rng)
            if not prices:
                raise SystemExit(f"no active priced listings for input source {source!r}")

            base = (index + 1) * 1000
            items = [
                make_item(demo_slug, base + offset + 1, price, True, rng)
                for offset, price in enumerate(prices)
            ]
            details = {item["product_id"]: item for item in items}
            for offset, price in enumerate(sold):
                item = make_item(demo_slug, base + len(items) + offset + 1, price, False, rng)
                details[item["product_id"]] = item

            out_dir = args.out / demo_slug
            out_dir.mkdir(parents=True, exist_ok=True)
            (out_dir / "list.json").write_text(
                json.dumps({"items": items}, ensure_ascii=False, indent=2) + "\n",
                encoding="utf-8",
            )
            (out_dir / "details.json").write_text(
                json.dumps(details, ensure_ascii=False, indent=2) + "\n",
                encoding="utf-8",
            )
            print(f"{source} -> {demo_slug}: {len(items)} active, {len(sold)} sold")
    finally:
        db.close()


if __name__ == "__main__":
    main()
