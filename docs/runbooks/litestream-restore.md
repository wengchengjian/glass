# Litestream restore runbook

Litestream continuously replicates `catalog.db` and `runtime.db` to object
storage. This procedure restores both files from a replica.

1. Stop the master so no process holds the databases:

   ```bash
   sudo systemctl stop glass-master-rust
   ```

2. Restore each database into the configured storage directory. Keep the
   original files until the restored copy is verified:

   ```bash
   sudo -u glass litestream restore -config /etc/glass/litestream.yml \
     -o /opt/glass/data/catalog.db /opt/glass/data/catalog.db
   ```

3. Start the master. Migrations run automatically.
4. Check `glass-master stats --config /etc/glass/master.yaml` and log in to the
   dashboard. Re-enable writes only after the counts look correct.

If the replica is older than the last accepted snapshot, restore the newest
local backup instead and treat the gap as data loss. Record the incident and
the chosen restore point.
