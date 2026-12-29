# Codeguard desk

The app behind the audit desk: the agents, their chat, and the server that runs them. Agents run
only on this computer, or in the container, through Claude Code or Codex.

| Path | What it is |
|---|---|
| `crates/codeguard-core` | The engine and the `codeguard` server |
| `crates/codeguard-app` | The desktop app (macOS) |
| `frontend` | The interface |
| `companies/codeguard_audit` | The audit desk: its agents and their briefs |
| `vendor` | Public libraries, as submodules |
| `patches` | Changes applied to them before a build |

Build the hosted version with [`deploy/build.sh`](../deploy/README.md). For the desktop app:

```bash
git submodule update --init --recursive --depth 1
app/scripts/codeguard.sh build
app/scripts/codeguard.sh open
```

Licensed under GPL-3.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
