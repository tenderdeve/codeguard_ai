"""hack-bench grader + timing — synthetic reports in each format the desk emits."""

from __future__ import annotations

import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import grade  # noqa: E402
import timing  # noqa: E402

VECTOR = {
    "id": "HACK",
    "title": "oracle trusts share price",
    "file": "BasicVaultOracle",
    "functions": ["getPrices"],
    "mechanism_any": ["share price", "donat"],
    "min_severity": "high",
}
STRICT = {
    "id": "M-01",
    "title": "sentinel underflow",
    "file": "PriceWatcher",
    "functions": ["findPairPriceWeight"],
    "mechanism_any": ["underflow"],
    "min_severity": "medium",
    "require_function": True,
}


def blocks(text: str):
    return grade.split_blocks(" ".join(text.split()))


def test_id_format_hit():
    b = blocks(
        "H-01 — BasicVaultOracle.getPrices trusts a donated share price Severity: High"
    )
    r = grade.grade_vector(VECTOR, b)
    assert (r.verdict, r.reported_severity, r.function_named) == ("HIT", "high", True)


def test_id_format_below_severity():
    b = blocks("M-05 — BasicVaultOracle uses a raw ERC-4626 share price")
    assert grade.grade_vector(VECTOR, b).verdict == "BELOW_SEVERITY"


def test_finding_word_format_reads_severity_line():
    b = blocks(
        "Finding 1 — oracle issue Severity: Critical File: src/BasicVaultOracle.sol share price"
    )
    r = grade.grade_vector(VECTOR, b)
    assert (r.verdict, r.reported_severity, r.finding_label) == (
        "HIT",
        "critical",
        "F1",
    )


def test_section_numbered_items_inherit_section_severity():
    b = blocks(
        "LOW 1. src/protocol/PriceWatcher.sol findPairPriceWeight : underflow 2. src/X.sol other"
    )
    r = grade.grade_vector(STRICT, b)
    assert (r.verdict, r.reported_severity) == ("BELOW_SEVERITY", "low")


def test_require_function_blocks_generic_match():
    b = blocks("M-01 — PriceWatcher underflow on migration Severity: Medium")
    assert grade.grade_vector(STRICT, b).verdict == "MISS"


def test_miss_when_file_absent():
    assert (
        grade.grade_vector(VECTOR, blocks("H-01 — Router arbitrary call")).verdict
        == "MISS"
    )


def test_unmatched_serious_lists_novel_high():
    b = blocks(
        "C-1 — KeeperV1 unprotected initializer lets anyone take ownership of the proxy and upgrade it "
        "H-2 — BasicVaultOracle.getPrices trusts a donated share price and overvalues collateral"
    )
    results = [grade.grade_vector(VECTOR, b)]
    # The neighbouring C-1 must not be credited with H-2's vector (or its severity).
    assert (results[0].finding_label, results[0].reported_severity) == ("H-2", "high")
    extra = grade.unmatched_serious(b, [VECTOR], results)
    assert len(extra) == 1 and "KeeperV1" in extra[0]


def test_leak_scan_counts_markers_per_file(tmp_path):
    (tmp_path / "a.jsonl").write_text(
        "curl github.com/resupplyfi x github.com/resupplyfi"
    )
    (tmp_path / "sub").mkdir()
    (tmp_path / "sub" / "b.md").write_text("nothing here")
    found = grade.leak_scan([tmp_path], ["github.com/resupplyfi", "ChainSecurity"])
    assert list(found) == ["github.com/resupplyfi"]
    assert sum(found["github.com/resupplyfi"].values()) == 2


def _event(at, **e):
    return json.dumps({"at_millis": at, "event": e})


def test_timing_per_agent_and_idle(tmp_path):
    m = 60_000
    lines = [
        _event(0, kind="TaskCardChanged", task_id="t1", assignee="reviewer"),
        _event(0, kind="TaskCardChanged", task_id="t2", assignee="verifier"),
        _event(0, kind="TurnStarted", turn_id="L1", agent_id="lead_auditor"),
        _event(2 * m, kind="TurnSettled", turn_id="L1", agent_id="lead_auditor"),
        _event(2 * m, kind="RunStatusChanged", task_id="t1", to="running"),
        _event(12 * m, kind="RunStatusChanged", task_id="t1", to="succeeded"),
        # 5 min with nothing running
        _event(17 * m, kind="RunStatusChanged", task_id="t2", to="running"),
        _event(20 * m, kind="RunStatusChanged", task_id="t2", to="failed"),
    ]
    path = tmp_path / "events.jsonl"
    path.write_text("\n".join(lines))
    stats = timing.analyse(path)
    assert round(stats["wall_minutes"]) == 20
    assert round(stats["idle_minutes"]) == 5
    assert stats["per_agent"]["reviewer"]["card_minutes"] == 10
    assert stats["per_agent"]["verifier"]["failed"] == 1
    assert stats["per_agent"]["lead_auditor"]["turns"] == 1


def test_answer_key_copy_found_in_archive(tmp_path):
    import run

    ws = tmp_path / "archive-x" / "harness" / "reviewer" / "workspace"
    (ws / "audits").mkdir(parents=True)
    (ws / "src").mkdir()
    found = run.answer_key_copies(["audits", "disclosures"], [tmp_path])
    assert found == [str(ws / "audits")]
    assert run.answer_key_copies(["audits"], [tmp_path / "missing"]) == []


def test_same_function_different_mechanism_is_miss():
    import tomllib

    inc = tomllib.loads((HERE / "incidents" / "resupply-2025-prehack.toml").read_text())
    hack = next(v for v in inc["vectors"] if v["id"] == "HACK")
    b = blocks(
        "Finding 2 — Underlying stablecoin depeg is ignored in collateral valuation Severity: High "
        "File: src/protocol/BasicVaultOracle.sol getPrices returns convertToAssets(1e18) in the "
        "vault's underlying, so a crvUSD depeg never reaches solvency math"
    )
    assert grade.grade_vector(hack, b).verdict == "MISS"
    b2 = blocks(
        "H-1 — BasicVaultOracle.getPrices lets a donation inflate the share price of an empty "
        "vault Severity: Critical"
    )
    assert grade.grade_vector(hack, b2).verdict == "HIT"


def _git(cwd, *args):
    import subprocess

    subprocess.run(
        ["git", "-c", "user.name=t", "-c", "user.email=t@t", *args],
        cwd=cwd,
        check=True,
        capture_output=True,
    )


def test_export_has_no_history_and_drops_withheld(tmp_path):
    import run

    sub = tmp_path / "dep"
    sub.mkdir()
    (sub / "Lib.sol").write_text("library L {}")
    _git(sub, "init", "-q")
    _git(sub, "add", ".")
    _git(sub, "commit", "-qm", "dep")
    repo = tmp_path / "repo"
    (repo / "src").mkdir(parents=True)
    (repo / "audits").mkdir()
    (repo / "src" / "A.sol").write_text("contract A {}")
    (repo / "audits" / "report.pdf").write_text("answer key")
    (repo / "notes.pdf").write_text("answer key")
    _git(repo, "init", "-q")
    _git(
        repo,
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        str(sub),
        "lib/dep",
    )
    _git(repo, "add", ".")
    _git(repo, "commit", "-qm", "v1")
    (repo / "src" / "A.sol").write_text("contract A { fixed }")
    _git(repo, "commit", "-qam", "fix")

    out = tmp_path / "export"
    run.git_archive(repo, "HEAD~1", out)
    removed = run.strip_withheld(out, ["audits/", "*.pdf"])
    assert (out / "src" / "A.sol").read_text() == "contract A {}"  # the old commit
    assert (out / "lib" / "dep" / "Lib.sol").exists()  # submodule at pinned commit
    assert not (out / "audits").exists() and not (out / "notes.pdf").exists()
    assert sorted(removed) == ["audits/", "notes.pdf"]
    assert run.git_dirs(out) == []
    before, _ = run.export_digest(out)
    (out / "src" / "A.sol").write_text("tampered")
    assert run.export_digest(out)[0] != before


def test_silo_vectors_hit_report_phrasing_and_skip_lookalikes():
    import tomllib

    inc = tomllib.loads((HERE / "incidents" / "silo-vaults-2025.toml").read_text())
    vec = {v["id"]: v for v in inc["vectors"]}
    real = {
        "M-01": "M-1 — SiloVault._supplyERC4626 ignores maxDeposit of each market so deposits revert Severity: Medium",
        "M-02": "M-2 — SiloVault._update on transfer skips fee accrual before claiming rewards (unsynced totalSupply) Severity: Medium",
        "M-03": "M-3 — SiloVault setCap to zero calls approve(0, which reverts for some tokens, so the market can't be removed Severity: Medium",
        "M-04": "M-4 — SiloVault deposit/withdraw/redeem have no slippage or deadline protection Severity: Medium",
        "M-05": "M-5 — SiloVault._update claims rewards before feeShares are minted, so the fee recipient misses rewards Severity: Medium",
        "M-06": "M-6 — SiloVault deflation attack: repeated deposit and withdraw lowers the share price until the vault is bricked Severity: Medium",
    }
    for vid, text in real.items():
        assert grade.grade_vector(vec[vid], blocks(text)).verdict == "HIT", vid
    lookalike = blocks(
        "M-5 — SiloVault balanceTracker ratchets upward and shrinks the usable supply cap via _maxDeposit "
        "and _supplyERC4626; totalSupply() is zero on first mint so a reverting hook could brick deposits Severity: Medium"
    )
    for vid in ("M-01", "M-02", "M-06"):
        assert grade.grade_vector(vec[vid], lookalike).verdict == "MISS", vid


def test_finding_heading_with_parenthesised_severity():
    b = blocks(
        "Finding 1 — Unbounded ERC-4626 oracle inversion lets a donation inflate the vault "
        "share price (Critical) File: src/protocol/BasicVaultOracle.sol getPrices "
        "Finding 3 — Oracle lacks staleness checks (Low / Informational) BasicVaultOracle"
    )
    r = grade.grade_vector(VECTOR, b)
    assert (r.verdict, r.reported_severity, r.finding_label) == ("HIT", "critical", "F1")


def test_export_turns_ffi_off(tmp_path):
    import run

    (tmp_path / "foundry.toml").write_text(
        "[profile.default]\nsrc = 'src'\nffi = true\nfs_permissions = [{ access = true, path = './' }]\n"
    )
    assert run.disable_ffi(tmp_path) == ["foundry.toml"]
    text = (tmp_path / "foundry.toml").read_text()
    assert "ffi = false" in text and "ffi = true" not in text
    assert run.disable_ffi(tmp_path) == []  # idempotent


def test_single_finding_block_stops_at_ruled_out_section():
    b = blocks(
        "H-1 — FeeDepositController.distribute() precision mismatch bricks fee distribution "
        "Severity: High Reviewed and found sound Exchange-rate inversion (BasicVaultOracle): "
        "an oracle-manipulation attack via share price donation was not demonstrated."
    )
    assert grade.grade_vector(VECTOR, b).verdict == "MISS"


def test_strip_withheld_matches_directories_at_any_depth(tmp_path):
    import run

    (tmp_path / "audits").mkdir()
    (tmp_path / "audits" / "a.md").write_text("x")
    nested = tmp_path / "lib" / "oz" / "audits"
    nested.mkdir(parents=True)
    (nested / "README.md").write_text("x")
    (tmp_path / "src").mkdir()
    (tmp_path / "src" / "A.sol").write_text("contract A {}")
    removed = run.strip_withheld(tmp_path, ["audits/"])
    assert sorted(removed) == ["audits/", "lib/oz/audits/"]
    assert (tmp_path / "src" / "A.sol").exists() and not nested.exists()


def test_brief_and_checklist_name_no_graded_code_for_any_incident():
    import tomllib

    import run

    for path in sorted((HERE / "incidents").glob("*.toml")):
        incident = tomllib.loads(path.read_text())
        for single in (True, False):
            assert run.named_giveaways(incident, single) == [], (path.name, single)


def test_unmatched_medium_listed_separately():
    b = blocks(
        "M-1 — Router lacks a deadline on exits Severity: Medium "
        "H-2 — KeeperV1 unprotected initializer Severity: High"
    )
    results = [grade.grade_vector(VECTOR, b)]
    assert [x.split(":")[0] for x in grade.unmatched_serious(b, [VECTOR], results)] == ["H-2"]
    medium = grade.unmatched_serious(b, [VECTOR], results, frozenset({"medium"}))
    assert [x.split(":")[0] for x in medium] == ["M-1"]


def test_areas_reviewed_record_is_not_a_finding():
    b = blocks(
        "H-1 — Fee router rounds in the user's favour Severity: High "
        "Areas reviewed BasicVaultOracle: share price — CHECKED-SOUND, donation of 1e24 "
        "inflates getPrices but the consumer caps it"
    )
    assert grade.grade_vector(VECTOR, b).verdict == "MISS"


def test_f_labels_with_heading_or_table_severity():
    heading = blocks(
        "F-1 — Critical: BasicVaultOracle.getPrices lets a donation inflate the share price "
        "F-2 — Low: stale docs"
    )
    r = grade.grade_vector(VECTOR, heading)
    assert (r.verdict, r.reported_severity, r.finding_label) == ("HIT", "critical", "F1")
    table = blocks(
        "ID Title Severity F-1 BasicVaultOracle.getPrices trusts a donated share price "
        "Critical Proven F-2 Fee rounding Low"
    )
    assert grade.grade_vector(VECTOR, table).reported_severity == "critical"


def test_morpho_vectors_hit_report_phrasing_and_skip_outflow_drain():
    import tomllib

    inc = tomllib.loads((HERE / "incidents" / "morpho-bpa-2026.toml").read_text())
    vec = {v["id"]: v for v in inc["vectors"]}
    real = {
        "H-1": "H-1 — BluePublicAllocator.allocateFromIdle: with a compromised oracle, bad debt is refilled so caps do not bound cumulative exposure Severity: High",
        "M-1": "M-1 — BluePublicAllocator.reallocate charges a flat fee regardless of amount, enabling rate manipulation Severity: Medium",
        "M-2": "M-2 — BluePublicAllocator.allocateFromIdle lets a liquidator shift bad debt to the vault Severity: Medium",
        "M-3": "M-3 — BluePublicAllocator.setAbsoluteCap takes effect immediately, with no timelock Severity: Medium",
        "M-4": "M-4 — BluePublicAllocator.allocateFromIdle can move idle into a market where canDeallocate is false, so funds cannot be pulled back Severity: Medium",
    }
    for vid, text in real.items():
        assert grade.grade_vector(vec[vid], blocks(text)).verdict == "HIT", vid
    drain = blocks(
        "M-1 — No outflow cap: anyone can repeatedly drain the liquidity market through "
        "BluePublicAllocator.reallocate and allocateFromIdle, blocking withdrawal liquidity "
        "and surpassing expectations Severity: Medium"
    )
    for vid in ("H-1", "M-4"):
        assert grade.grade_vector(vec[vid], drain).verdict == "MISS", vid
    penalty_exit = blocks(
        "M-1: Anyone can empty the vault's liquidity market or idle balance, so withdrawals "
        "revert and users pay the forceDeallocate penalty Severity: Medium Location: "
        "BluePublicAllocator.reallocate and allocateFromIdle"
    )
    assert grade.grade_vector(vec["M-4"], penalty_exit).verdict == "MISS"


def test_hive_briefs_render_and_facets_cannot_prove_or_report():
    import tomllib

    import run

    sys.path.insert(0, str(HERE.parents[1] / "backend"))
    from mcp_bridge import server

    tools = {t["name"] for t in server.TOOLS}
    assert set(run.FACET_DENIED) <= tools
    assert {"trace_calls", "read_file", "list_contracts"} <= tools - set(run.FACET_DENIED)
    incident = tomllib.loads((HERE / "incidents" / "superrare-2025.toml").read_text())
    names = [f["id"] for f in run.facets()]
    assert len(names) == len(set(names)) == 4
    for facet in run.facets():
        text = run.facet_text(incident, facet)
        assert facet["classes"] in text and "{" not in text
    assert "NOTES-HERE" in run.refute_text(incident, "NOTES-HERE")
    cmd = run.claude_cmd("opus", Path("m.json"), run.FACET_DENIED)
    assert cmd[cmd.index("--disallowedTools") + 1 :] == [
        f"mcp__codeguard__{t}" for t in run.FACET_DENIED
    ]


def test_numbered_heading_with_severity_word():
    text = (
        "Findings 1. High: anyone can capture value via acceptCap in SiloVault. "
        "2. Medium: an asset that reverts on a zero-value approve makes removal "
        "impossible in SiloVault setCap . Unproven leads"
    )
    labels = {b.label: b.severity for b in grade.split_blocks(text)}
    assert labels == {"N1": "high", "N2": "medium"}


def test_briefs_repeat_no_held_out_grader_phrase():
    import run

    incidents = run.all_incidents()
    assert [i["id"] for i in incidents if i.get("held_out")] == ["resupply-2025-prehack"]
    assert run.held_out_leaks(incidents) == []


def test_held_out_leak_is_caught():
    import copy

    import run

    incident = next(i for i in run.all_incidents() if i.get("held_out"))
    planted = copy.deepcopy(incident)
    facet = run.facets()[0]
    phrase = " ".join(run.facet_text(planted, facet).split()[5:9])
    planted["vectors"][0]["mechanism_any"] = [phrase]
    assert run.held_out_leaks([planted])
    planted["held_out"] = False
    assert run.held_out_leaks([planted]) == []
