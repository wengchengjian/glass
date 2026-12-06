# Cloudflare Tunnel runbook

This deployment mode keeps the master's human plane on loopback and exposes it
through a named tunnel. The machine plane is never published through the tunnel.

1. Create a tunnel in the Cloudflare dashboard and install `cloudflared` on the
   control-plane host.
2. Point the tunnel's public hostname at `http://127.0.0.1:8081`.
3. Keep `master.bind_addr` on loopback and set `master.trust_proxy_headers` only
   if the tunnel is the sole ingress.
4. Start the service:

   ```bash
   sudo systemctl enable --now glass-cloudflared
   sudo systemctl enable --now glass-master-rust
   ```

5. Verify `/healthz` through the public hostname, then log in and confirm that
   `/api/overview` is reachable only with a valid session cookie.

Rollback: stop the tunnel unit and use the previous tunnel token/config. No
database change is involved.
