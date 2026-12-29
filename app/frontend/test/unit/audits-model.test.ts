import { describe, expect, it } from "vitest";

import type { AuditEntry } from "@/api/audits";
import { auditBrief, buildAudits, severityRank } from "@/views/audits/model";

let seq = 0;

function call(
  tool: string,
  args: Record<string, string>,
  result: AuditEntry["result"] | null,
  status: "done" | "error" = "done",
  target = "vault",
): AuditEntry[] {
  const id = `call-${++seq}`;
  const started: AuditEntry = { at: seq * 10, target, tool, status: "started", call: id, args };
  if (result === null) return [started];
  return [started, { at: seq * 10 + 5, target, tool, status, call: id, result }];
}

const start = (target: string, at: number): AuditEntry => ({ at, target, tool: "audit", status: "done" });

const proof = (file: string, passed: boolean, ran = true) =>
  call(
    "create_proof_of_code_and_test",
    { filename: file, proof_code: `// ${file}` },
    { proof_file: `test/${file}`, passed, ran, output: passed ? "[PASS]" : "[FAIL]" },
  );

const verify = (title: string, severity: string, disposition: string | null, file?: string) =>
  call(
    "verify_finding",
    {
      finding_title: title,
      severity,
      finding_description: `${title} described`,
      ...(file ? { proof_file: `test/${file}` } : {}),
    },
    { disposition, reasoning: `${title} reasoned`, proof_passed: disposition === "PROVEN_SEVERITY_HELD" },
  );

describe("buildAudits", () => {
  it("returns nothing for an empty record", () => {
    expect(buildAudits([])).toEqual([]);
  });

  it("starts a new audit at every recorded start, newest first, even for the same target", () => {
    const audits = buildAudits([
      start("vault", 100),
      ...call("list_contracts", {}, {}),
      start("vault", 200),
      start("bridge", 300),
    ]);
    expect(audits.map((a) => [a.target, a.startedAt])).toEqual([
      ["bridge", 300],
      ["vault", 200],
      ["vault", 100],
    ]);
    expect(new Set(audits.map((a) => a.id)).size).toBe(3);
    expect(audits[2].steps.map((s) => s.text)).toEqual(["Listed the contracts"]);
    expect(audits[1].steps).toEqual([]);
  });

  it("keeps a call's result with the audit that started the call", () => {
    const [started, done] = call("forge_build", {}, {});
    const audits = buildAudits([start("vault", 1), started, start("bridge", 2), done]);
    expect(audits[1].steps).toMatchObject([{ text: "Compiled the code", state: "done" }]);
    expect(audits[0].steps).toEqual([]);
  });

  it("takes each verdict from the recorded disposition only", () => {
    const [audit] = buildAudits([
      start("vault", 1),
      ...proof("A.t.sol", true),
      ...verify("Held", "Critical", "PROVEN_SEVERITY_HELD", "A.t.sol"),
      ...proof("B.t.sol", true),
      ...verify("Split", "High", "CONTESTED_NEEDS_HUMAN", "B.t.sol"),
      ...verify("Claimed proven in words", "Critical", null),
      ...verify("Unknown ruling", "Low", "SOMETHING_ELSE"),
    ]);
    const verdicts = Object.fromEntries(audit.findings.map((f) => [f.title, f.verdict]));
    expect(verdicts).toEqual({
      Held: "proven",
      Split: "contested",
      "Claimed proven in words": "unproven",
      "Unknown ruling": "unproven",
    });
  });

  it("attaches the proof code and output a finding was verified against", () => {
    const [audit] = buildAudits([
      start("vault", 1),
      ...proof("A.t.sol", true),
      ...verify("Held", "Critical", "PROVEN_SEVERITY_HELD", "A.t.sol"),
    ]);
    expect(audit.findings[0]).toMatchObject({
      severity: "critical",
      description: "Held described",
      reasoning: "Held reasoned",
      proof: { file: "A.t.sol", code: "// A.t.sol", output: "[PASS]", passed: true, ran: true },
    });
  });

  it("lists a passing proof nobody reviewed as pending, and never a failing one", () => {
    const [audit] = buildAudits([
      start("vault", 1),
      ...proof("Share_inflation.t.sol", true),
      ...proof("Broken.t.sol", false),
    ]);
    expect(audit.findings).toHaveLength(1);
    expect(audit.findings[0]).toMatchObject({
      title: "Share inflation",
      verdict: "pending",
      severity: "unrated",
    });
  });

  it("does not record a finding from a review that errored or never finished", () => {
    const [audit] = buildAudits([
      start("vault", 1),
      ...call("verify_finding", { finding_title: "Errored" }, { error: "boom" }, "error"),
      ...call("verify_finding", { finding_title: "Still running" }, null),
    ]);
    expect(audit.findings).toEqual([]);
    expect(audit.steps.map((s) => s.state)).toEqual(["failed", "running"]);
  });

  it("orders findings by severity, worst first", () => {
    const [audit] = buildAudits([
      start("vault", 1),
      ...verify("l", "Low", null),
      ...verify("c", "Critical", null),
      ...verify("m", "Medium", null),
    ]);
    expect(audit.findings.map((f) => f.title)).toEqual(["c", "m", "l"]);
    expect(severityRank("critical")).toBeLessThan(severityRank("unrated"));
  });

  it("describes proof steps by what the tool recorded", () => {
    const [audit] = buildAudits([
      start("vault", 1),
      ...proof("A.t.sol", true),
      ...proof("B.t.sol", false),
      ...proof("C.t.sol", false, false),
      ...call("read_file", { path: "src/Vault.sol" }, null),
    ]);
    expect(audit.steps.map((s) => [s.text, s.state])).toEqual([
      ["Proof passed: A.t.sol", "passed"],
      ["Proof failed: B.t.sol", "failed"],
      ["Proof did not run: C.t.sol", "failed"],
      ["Reading src/Vault.sol", "running"],
    ]);
  });

  it("carries the report only once the report file exists", () => {
    const args = { title: "Vault audit", report_markdown: "## Summary" };
    const [pending] = buildAudits([start("vault", 1), ...call("generate_report", args, null)]);
    expect(pending.report).toBeNull();
    const [done] = buildAudits([
      start("vault", 1),
      ...call("generate_report", args, { report_file: "vault.pdf" }),
    ]);
    expect(done.report).toEqual({ title: "Vault audit", markdown: "## Summary", file: "vault.pdf" });
  });
});

describe("auditBrief", () => {
  it("names the target, the default scope and the proof rule", () => {
    const brief = auditBrief("vault", null, "  ");
    expect(brief).toContain("Security-audit vault.");
    expect(brief).toContain("Scope: every contract that is not an interface");
    expect(brief).toContain("create_proof_of_code_and_test");
    expect(brief).toContain("verify_finding");
    expect(brief).toContain("generate_report");
    expect(brief).not.toContain("workspace is");
  });

  it("uses the given scope and path", () => {
    const brief = auditBrief("vault", "/srv/vault", " only Vault.sol ");
    expect(brief).toContain("Scope: only Vault.sol");
    expect(brief).toContain("the workspace is /srv/vault.");
  });
});
