# ADR 0005: Open-source shell and extension points

## Context

This repository is the public, AGPL-3.0 shell of a private deployment. The
public tree keeps the distributed crawl architecture but deliberately excludes
marketplace-specific crawlers, anti-bot work, game parsers, valuation models,
and real catalog data.

## Decision

The shell ships neutral extension points and demo implementations:

| Extension point | Crate | Demo implementation |
|---|---|---|
| `Marketplace` | `glass-host` | `DemoMarketplace` reads bundled synthetic fixtures |
| `DetailParser` | `glass-core` | `DefaultDetailParser` passes through the raw payload |
| `GameValuer` | `glass-valuer` | `DemoValuer` uses a transparent level/rarity formula |
| `GameDef` / `Source` | `glass-core`, `glass-proto` | one demo game and two demo sources |

The demo pipeline is intentionally offline: `DemoMarketplace` never opens a
network connection. A real deployment replaces these implementations while
keeping the master/host protocol, queue, leases, proxy budget, adaptive
pacing, auth, and dashboard unchanged.

Excluded from the public tree:

- site-specific crawler modules, request-signing scripts, browser automation,
  and challenge-solving assets;
- game-specific parsers, feature engineering, trained models, and valuation
  logic;
- production configuration, credentials, real listings, and deployment
  history.

## Consequences

- The public build compiles and runs end-to-end with synthetic data, but does
  not crawl any real site out of the box.
- Forks own the compliance and terms-of-service review for any marketplace
  integration they add.
- The protocol and storage schemas remain stable, so a private integration can
  track the public shell with a thin adapter layer.
