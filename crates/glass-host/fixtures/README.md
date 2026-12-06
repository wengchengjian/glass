# Demo fixtures

These files are synthetic and contain no marketplace names, game names, product
ids, titles, tags, raw payloads, credentials, or user data.

They were produced with `tools/make_demo_fixtures.py` from an anonymized catalog
sample. The generator carries over only sampled **numeric prices** and the
active/sold mix; every identifier, title, tag, and attribute in the output is
generated. Prices are rounded to the nearest 10.

`DemoMarketplace` serves the files from the binary (via `include_str!`) so the
shell can run end-to-end without network access. Regenerate them with:

```bash
python tools/make_demo_fixtures.py \
  --catalog /path/to/catalog.db \
  --out crates/glass-host/fixtures \
  --source old-a=demo-market \
  --source old-b=demo-exchange
```
