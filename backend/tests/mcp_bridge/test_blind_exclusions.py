"""AUDIT_MCP_EXCLUDE and AUDIT_PRECEDENT_EXCLUDE in the audit MCP bridge."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from mcp_bridge import precedent_filter, server


@pytest.fixture
def repo(tmp_path, monkeypatch):
    (tmp_path / "src").mkdir()
    (tmp_path / "src" / "Pair.sol").write_text("contract Pair { function swap() external {} }")
    (tmp_path / "audits").mkdir()
    (tmp_path / "audits" / "Prior.sol").write_text("contract PriorAuditNote {}")
    (tmp_path / "audits" / "report.pdf").write_text("%PDF answer key")
    (tmp_path / "docs" / "disclosures").mkdir(parents=True)
    (tmp_path / "docs" / "disclosures" / "Hack.sol").write_text("contract Disclosed {}")
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    monkeypatch.delenv("AUDIT_MCP_EXCLUDE", raising=False)
    monkeypatch.delenv("AUDIT_PRECEDENT_EXCLUDE", raising=False)
    return tmp_path


@pytest.mark.usefixtures("repo")
def test_without_exclude_everything_is_readable():
    assert "PriorAuditNote" in server.tool_read_file({"path": "audits/Prior.sol"})
    listing = server.tool_list_contracts({})
    assert "audits/Prior.sol" in listing


@pytest.mark.usefixtures("repo")
def test_excluded_directory_is_refused_and_unlisted(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "audits/,disclosures/")
    with pytest.raises(server.ToolError, match="withheld"):
        server.tool_read_file({"path": "audits/Prior.sol"})
    with pytest.raises(server.ToolError, match="withheld"):
        server.tool_read_file({"path": "docs/disclosures/Hack.sol"})
    listing = server.tool_list_contracts({})
    assert "audits/" not in listing
    assert "disclosures" not in listing
    assert "src/Pair.sol" in listing
    assert "contract Pair" in server.tool_read_file({"path": "src/Pair.sol"})


@pytest.mark.usefixtures("repo")
def test_glob_and_path_tricks_are_refused(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "*.pdf,audits/")
    for path in ("audits/report.pdf", "./audits/report.pdf", "src/../audits/Prior.sol"):
        with pytest.raises(server.ToolError, match="withheld"):
            server.tool_read_file({"path": path})


def test_directory_pattern_does_not_match_file_name(repo, monkeypatch):
    (repo / "src" / "audits").write_text("not a dir")  # a file literally named audits
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "audits/")
    assert "not a dir" in server.tool_read_file({"path": "src/audits"})


@pytest.mark.usefixtures("repo")
def test_precedent_path_argument_honours_exclude(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "audits/")
    with pytest.raises(server.ToolError, match="withheld"):
        server.tool_match_historical_exploits({"anchor": "Pair.swap", "path": "audits/Prior.sol"})


class _FakeResponse:
    def __init__(self, body: dict[str, Any]):
        self._raw = json.dumps(body).encode()

    def read(self) -> bytes:
        return self._raw

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


def _capture_precedent_call(monkeypatch, matches: list[dict]) -> list[dict]:
    sent: list[dict] = []

    def fake_urlopen(req, timeout=None):  # noqa: ARG001 - urlopen signature
        sent.append(json.loads(req.data.decode()))
        return _FakeResponse({"matches": matches})

    monkeypatch.setattr(server.urllib.request, "urlopen", fake_urlopen)
    return sent


MATCHES = [
    {"name": "ResupplyFi", "external_id": "2025-06-resupplyfi", "score": 0.86},
    {"name": "Rikkei", "external_id": "2022-04-rikkei", "score": 0.78},
]
PROBE = {"anchor": "Pair.swap", "hypothesis": "oracle manipulation"}
LOOKALIKES = [
    {
        "name": "Resupply Fi",
        "hack_id": "defi_hacklabs:2025-06-resupplyfi",
        "source_url": "https://github.com/SunWeb3Sec/DeFiHackLabs/blob/main/src/test/2025-06/ResupplyFi_exp.sol",
        "score": 0.9,
    },
    {
        "name": "Vault Donation",
        "external_id": "2025-07-donation",
        "root_cause": "Copycat of the Resupply share-price inflation.",
        "score": 0.8,
    },
    {"name": "Rikkei", "external_id": "2022-04-rikkei", "one_liner": "Oracle reset.", "score": 0.7},
]


@pytest.mark.usefixtures("repo")
def test_precedent_exclude_is_sent_and_enforced(monkeypatch):
    monkeypatch.setenv("AUDIT_PRECEDENT_EXCLUDE", "2025-06-resupplyfi")
    sent = _capture_precedent_call(monkeypatch, MATCHES)
    out = server.tool_match_historical_exploits(PROBE)
    assert sent[0]["exclude_external_ids"] == ["2025-06-resupplyfi"]
    assert "ResupplyFi" not in out
    assert "Rikkei" in out


@pytest.mark.usefixtures("repo")
def test_precedent_without_exclude_is_unchanged(monkeypatch):
    sent = _capture_precedent_call(monkeypatch, MATCHES)
    out = server.tool_match_historical_exploits(PROBE)
    assert "exclude_external_ids" not in sent[0]
    assert "ResupplyFi" in out


@pytest.mark.usefixtures("repo")
def test_slug_exclusion_drops_metadata_and_text_hits(monkeypatch, capsys):
    monkeypatch.setenv("AUDIT_PRECEDENT_EXCLUDE", "resupply")
    _capture_precedent_call(monkeypatch, LOOKALIKES)
    out = server.tool_match_historical_exploits(PROBE)
    assert "match_count: 1" in out and "Rikkei" in out
    assert "resupply" not in out.lower()
    log = capsys.readouterr().out
    assert "precedents withheld 2 (metadata 1, text 1)" in log
    assert "resupply" not in log.lower()


@pytest.mark.usefixtures("repo")
@pytest.mark.parametrize(
    "anchor",
    ["", "   ", "Pair", "swap", "Pair.", "Pair.withdraw", "Router.swap", "src/Pair.sol:mint"],
)
def test_precedent_lookup_without_a_code_anchor_is_refused(monkeypatch, anchor):
    sent = _capture_precedent_call(monkeypatch, MATCHES)
    with pytest.raises(server.ToolError, match="anchor|Anchor"):
        server.tool_match_historical_exploits({"anchor": anchor, "hypothesis": "oracle"})
    assert sent == []


@pytest.mark.usefixtures("repo")
@pytest.mark.parametrize("anchor", ["Pair.swap", "src/Pair.sol:swap", "./src/Pair.sol:swap"])
def test_precedent_lookup_accepts_contract_or_file_anchor(monkeypatch, anchor):
    _capture_precedent_call(monkeypatch, MATCHES)
    out = server.tool_match_historical_exploits({"anchor": anchor, "hypothesis": "oracle"})
    assert "Rikkei" in out


@pytest.mark.usefixtures("repo")
def test_precedent_anchor_in_withheld_file_is_refused(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "audits/")
    (Path(server._repo_root()) / "audits" / "Prior.sol").write_text(
        "contract PriorAuditNote { function leak() external {} }"
    )
    with pytest.raises(server.ToolError, match="withheld|not a function"):
        server.tool_match_historical_exploits({"anchor": "PriorAuditNote.leak", "hypothesis": "x"})
    with pytest.raises(server.ToolError, match="withheld"):
        server.tool_match_historical_exploits({"anchor": "audits/Prior.sol:leak", "hypothesis": "x"})


def test_forge_refused_while_withheld_files_are_in_the_repo(repo, monkeypatch):
    (repo / "audit-report").mkdir()
    (repo / "audit-report" / "desk-audit.pdf").write_text("%PDF generated")
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "audits/")
    with pytest.raises(server.ToolError, match="withheld path 'audits"):
        server._run(["forge", "test"])
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "*.pdf,disclosures/")
    for p in (repo / "audits").iterdir():
        p.unlink()
    (repo / "audits").rmdir()
    (repo / "docs" / "disclosures" / "Hack.sol").unlink()
    (repo / "docs" / "disclosures").rmdir()
    monkeypatch.setattr(server.shutil, "which", lambda _b: None)
    with pytest.raises(server.ToolError, match="not on PATH"):
        server._run(["forge", "test"])


@pytest.mark.parametrize(
    ("text", "named"),
    [
        ("src/test/2025-07/SuperRare_exp.sol", ["superrare"]),
        ("Super Rare staking drained", ["superrare"]),
        ("defi_hacklabs:2025-07-superrare", ["superrare"]),
        ("MORPHO blue market", ["morpho"]),
        ("polymorphous proxy", []),
        ("isolated silos, siloed funds", []),
        ("Silo Finance", ["silofinance"]),
        ("2025-06-silo-finance", ["silofinance"]),
        ("SiloFinance_exp.sol", ["silofinance"]),
    ],
)
def test_withheld_terms_match_slugs_ids_and_spacing(text, named):
    assert precedent_filter.mentions(text, ["superrare", "morpho", "silofinance"]) == named
