# Agent CLI & Cloudflare Access Managed OAuth Setup

This guide explains how to connect the `traceveil` CLI and Agent Skill to a
Cloudflare-hosted Traceveil deployment protected by **Cloudflare Access** using
**Cloudflare Access Managed OAuth (Beta)** — with **zero** extra SaaS apps and
**zero** Access Bypass rules.

## Architecture Overview

```text
1. Default Login — Device Authorization Grant (RFC 9728 / RFC 8414 / RFC 7591 + RFC 8628 + RFC 8707)
   traceveil auth login --url https://gps-fog-tracker.<team>.workers.dev
     -> probes /api/agent/me (Accept: application/json) -> 401 + resource_metadata
     -> fetches Authorization Server metadata (/.well-known/oauth-authorization-server)
     -> dynamically registers a public device client (no localhost callback port needed)
     -> prints Verification URL + short User Code (and optionally opens browser)
     -> approve in any browser (laptop / phone / SSH) via normal Cloudflare Access login
     -> polls token_endpoint -> stores access_token & long-lived refresh_token

2. Fallback PKCE Loopback / Manual Login (--pkce / --manual)
   traceveil auth login --url https://gps-fog-tracker.<team>.workers.dev --pkce
   traceveil auth login --url https://gps-fog-tracker.<team>.workers.dev --manual
     -> used automatically if device_authorization_endpoint is not advertised

3. Agent Queries (/api/agent/*)
   traceveil stats / tracks / regions / where / nearby
     -> Authorization: Bearer <access_token> (auto-refreshed via refresh_token)
     -> Cloudflare Access verifies Bearer token at the edge & injects Cf-Access-Jwt-Assertion
     -> Worker runs pure D1/R2 read-only queries; GPSL0 blobs decoded & cached locally
```

---

## Step 1: Enable Managed OAuth on Your Existing Access Application

In the **Cloudflare Zero Trust Dashboard**:

1. Open **Access** -> **Applications** and select your existing Traceveil application.
2. Open **Settings / Other settings** -> **OAuth** -> expand **Managed OAuth**:
   - Turn **Managed OAuth** **ON**.
   - Turn **Allow device authorization** **ON** (recommended — works seamlessly across desktop, SSH, WSL, and containers).
   - *(Optional)* Turn **Allow localhost clients** / **Allow loopback clients** **ON** if you also want `--pkce` fallback.
   - Recommended lifetimes:
     - **Grant session duration** (refresh token lifetime): e.g. `30d` or `1y`.
     - **Access token lifetime**: default `15m` (CLI silently refreshes with `refresh_token`).
3. Save the application.

No Bypass rules and no separate SaaS OIDC application are required.

---

## Step 2: Deploy the Worker

```bash
cd frontend
npx wrangler d1 migrations apply gps_tracks --remote
npm run deploy:cf
```

### Optional: Defense-in-Depth JWT Signature Verification inside the Worker

By default, `/api/agent/*` accepts requests authenticated by Cloudflare Access
at the edge (`Cf-Access-Jwt-Assertion`, `Cf-Access-Authenticated-User-Email`, or
`Authorization: Bearer ...`). For extra defense-in-depth (verifying the RS256/ES256
signature of `Cf-Access-Jwt-Assertion` inside the Worker itself against
`/cdn-cgi/access/certs`), optionally set:

```bash
cd frontend
npx wrangler secret put CF_ACCESS_TEAM_DOMAIN
# e.g. https://<team>.cloudflareaccess.com

npx wrangler secret put CF_ACCESS_AUD
# optional: Application Audience (AUD) tag from Access -> Application -> Overview

npx wrangler secret put CF_ACCESS_ALLOWED_EMAILS
# optional comma-separated allowlist, e.g. you@example.com
```

Verify Managed OAuth discovery from the terminal:

```bash
curl -sS -o /dev/null -D - -H "Accept: application/json" https://<your-traceveil-host>/api/agent/me
# Expected: HTTP 401 with Www-Authenticate: Bearer ..., resource_metadata="..."
```

---

## Step 3: Build & Install the `traceveil` CLI

Requires the **Rust toolchain** (`cargo`).

```bash
cargo install --path cli   # builds & installs `traceveil` onto your PATH
```

Or build locally without installing:

```bash
cd cli
cargo build --release      # binary at cli/target/release/traceveil(.exe)
```

Log in and run a query:

```bash
# Default RFC 8628 Device Flow (opens verification link automatically; works everywhere):
traceveil auth login --url https://<your-traceveil-host>

# Headless / SSH / cross-device without attempting to open a local browser:
traceveil auth login --url https://<your-traceveil-host> --no-browser

# Fallback PKCE loopback or manual callback flow:
traceveil auth login --url https://<your-traceveil-host> --pkce
traceveil auth login --url https://<your-traceveil-host> --manual

# Check status and query tracks:
traceveil auth status
traceveil stats
```

Credentials are stored with `0600` permissions in your OS application data directory
(not cache):
- Windows: `%LOCALAPPDATA%\traceveil\oauth.json`
- macOS: `~/Library/Application Support/traceveil/oauth.json`
- Linux: `$XDG_DATA_HOME/traceveil/oauth.json` (default `~/.local/share/traceveil/oauth.json`)

Override via `--token`, `TRACEVEIL_TOKEN`, `TRACEVEIL_AUTH_FILE`, or `TRACEVEIL_CONFIG_DIR`.

### Local Development Mode (No Cloudflare Required)

When running `cd frontend && npm run dev` (`http://localhost:3000`) with
`local-data/` populated, `vite-local-api.ts` serves matching `/api/agent/*`
endpoints locally with no login required:

```bash
traceveil --url http://localhost:3000 stats
traceveil --url http://localhost:3000 tracks list --limit 5
```

---

## Step 4: Install the Agent Skill

Copy or symlink `skills/traceveil` into your agent's skills directory (for
project-local agents inside this repo, `skills/traceveil/SKILL.md` is already
available).
