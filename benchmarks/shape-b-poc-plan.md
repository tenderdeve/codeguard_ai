# Plan — prove the Shape B PoC (bring-your-own-inference, harness in our cloud)

## The one claim to prove
> Reproduce the **known-good Resupply proven audit** (2 High + 1 Med, 3 passing PoCs) while the
> model runs as a **separate "customer" process driven over a networked ACP pump**, and the
> "enclave" side holds **zero Claude credentials**.

If that passes, the only net-new risk in Shape B (ACP over a tunnel) is retired. MCP-over-tunnel,
the proof bridge, proof>rebuttal review, dispatch and report are all already validated — the PoC
does NOT need to re-prove them, it reuses Resupply as the fixed ground truth.

Acceptance anchor for every milestone: the 3 Resupply proofs re-run green through the new path
(`forge test` → 8 tests, 0 fail), identical to the baseline.

---

## Milestone 0 — Baseline (already done; it's the control)
Desk drives LOCAL Claude Code over ACP local-stdio → Resupply audit, 2 High + 1 Med proven.
Evidence on hand: `benchmarks/resupply-2025/rerun-fixed-verifier/`. Nothing to build.

## Milestone 1 — ACP pump on localhost  ← the decisive, cheap test
**Goal:** insert a stdio↔WebSocket pump between OpenCompany and `claude-agent-acp`, both still on
one machine. If the same audit completes through the pump, the networked-ACP primitive works —
no cloud needed.
**Build (~1-2 days):**
- `acp-pump` (small, ~150 LOC): (a) enclave side — a shim OpenCompany launches as its ACP agent
  command; instead of exec'ing `claude-agent-acp`, it dials a WebSocket and relays stdio⇄WS.
  (b) customer side — a host that accepts the WS, spawns the real `claude-agent-acp` + `claude`,
  pumps its stdio to the socket. (OpenCompany still believes `transport="local"` — it talks to the shim.)
- Intercept the agent launch: point `[harness.acp]` at the shim, or PATH-shadow `claude-agent-acp`
  (PoC-grade; patch the vendored launcher only if needed).
**Test:** run the Resupply dispatch exactly as today; watch the audit flow through the WS.
**Acceptance:** audit completes; desk logs `PROVEN_SEVERITY_HELD`; the 3 PoCs re-run green.
**Evidence:** a WS traffic capture (JSON-RPC turns visible) + the matching report.
**Risk:** low. Same memory footprint as today + a tiny pump. Localhost latency negligible.

## Milestone 2 — Real two-box separation (the honest tunnel)
**Goal:** prove it over a real network, creds provably customer-side.
**Build (~1-2 days):**
- "Customer" = a second box / cloud VM running ONLY: the connector (pump host) + `claude` logged
  into a Claude subscription. "Enclave" = first box: OpenCompany + MCP bridge + Resupply + Foundry,
  with **NO `~/.claude` auth present**.
- Connector dials OUTBOUND to the enclave WS endpoint (NAT-friendly); wrap in **WSS + a short-lived token**.
- Point the enclave's Claude Code MCP config at the enclave bridge URL over the same tunnel (MCP = already HTTP).
**Test:** dispatch the Resupply audit from the enclave; inference happens on the customer box.
**Acceptance:**
- Audit completes + 3 PoCs green **with zero Claude creds on the enclave** (prove: `ls ~/.claude` empty / no token; audit still runs → inference is customer-side).
- Kill the tunnel mid-audit → reconnect → **session resumes** (ACP session id), run finishes.
**Evidence:** enclave shell showing no creds; connector package containing none of our harness code
(proves "harness never ships"); the report.
**Risk:** medium — WSS keep-alive through the tunnel, resume-on-reconnect. Both scoped.

## Milestone 3 — Full product loop (thin)
**Goal:** the shape a customer actually touches.
**Build (~1 week):**
- Dashboard: submit a GitHub URL → control plane provisions an ephemeral enclave (clone + Foundry
  + desk + bridge) → hands back a **one-command connector** carrying the tunnel token.
- Customer runs the connector (their Claude Code) → audit runs → signed report returns → **enclave
  destroyed, teardown attested**.
**Test:** a fresh repo end-to-end, operator doing nothing but clicking submit + running one command.
**Acceptance:** report delivered; enclave gone; no repo/transcript persists our side.
**Risk:** medium — enclave lifecycle + the **generalized build bring-up** (the known Silo wall).
Use a repo that builds cleanly first (Resupply); monorepos ride on the separate forge build-up.

---

## What this PoC deliberately does NOT try to prove (already done / out of scope)
- Proof engine quality, proof>rebuttal review — validated (Resupply, 8/8 unit).
- MCP over tunnel — it's HTTP already; M2 just points the URL remotely.
- Generalized arbitrary-repo build — separate track (forge build-up plan); PoC uses buildable repos.

## Decisions / dependencies before starting
- **ToS go/no-go** (driving a user's subscription Claude Code from a connector) — resolve in parallel;
  M1+M2 can proceed on our own account as a technical PoC regardless.
- Pick the M2 "customer" box (a cheap cloud VM or a second laptop).

## Bottom line
M1 alone (≈1-2 days, one machine) is enough to prove the core to you: the same proven Resupply audit,
driven over a WebSocket instead of a local pipe. M2 adds the real creds-stay-customer-side guarantee.
