import type { AuditEntry } from "@/api/audits";

export type Verdict = "proven" | "contested" | "unproven" | "pending";

export interface Proof {
  file: string;
  code: string;
  output: string;
  passed: boolean;
  ran: boolean;
}

export interface Finding {
  key: string;
  title: string;
  severity: string;
  description: string;
  reasoning: string;
  verdict: Verdict;
  proof: Proof | null;
}

export interface Report {
  title: string;
  markdown: string;
  file: string;
}

export interface Step {
  key: string;
  at: number;
  text: string;
  state: "running" | "done" | "passed" | "failed";
}

export interface Audit {
  id: string;
  target: string;
  startedAt: number;
  findings: Finding[];
  report: Report | null;
  steps: Step[];
}

const SEVERITIES = ["critical", "high", "medium", "low", "info"];

const DOING: Record<string, [string, string]> = {
  list_contracts: ["Listing the contracts", "Listed the contracts"],
  match_historical_exploits: ["Comparing with past hacks", "Compared with past hacks"],
  audit_checklist: ["Opening the audit checklist", "Read the audit checklist"],
  trace_calls: ["Tracing the calls between contracts", "Traced the calls between contracts"],
  forge_build: ["Compiling the code", "Compiled the code"],
  forge_test: ["Running the tests", "Ran the tests"],
  generate_report: ["Writing the report", "Wrote the report"],
};

function fileName(path: string | null | undefined): string {
  return (path ?? "").split("/").pop() ?? "";
}

export function severityRank(severity: string): number {
  const at = SEVERITIES.indexOf(severity.toLowerCase());
  return at === -1 ? SEVERITIES.length : at;
}

function describe(start: AuditEntry, end: AuditEntry | undefined): Pick<Step, "text" | "state"> {
  const args = start.args ?? {};
  const done = end !== undefined;
  const failed = end?.status === "error";
  const state: Step["state"] = !done ? "running" : failed ? "failed" : "done";
  if (start.tool === "read_file") {
    const path = args.path ?? "a file";
    return { text: `${failed ? "Could not read" : done ? "Read" : "Reading"} ${path}`, state };
  }
  if (start.tool === "create_proof_of_code_and_test") {
    const name = fileName(end?.result?.proof_file) || args.filename || "a new test";
    if (!done) return { text: `Running a proof: ${name}`, state };
    if (failed) return { text: `Proof could not run: ${name}`, state };
    if (end.result?.passed) return { text: `Proof passed: ${name}`, state: "passed" };
    return {
      text: `${end.result?.ran ? "Proof failed" : "Proof did not run"}: ${name}`,
      state: "failed",
    };
  }
  if (start.tool === "verify_finding") {
    const title = args.finding_title ?? "a finding";
    return { text: `${done ? "Second review done" : "Second review"}: ${title}`, state };
  }
  const [doing, did] = DOING[start.tool] ?? [start.tool, start.tool];
  return { text: failed ? `${doing} failed` : done ? did : doing, state };
}

function verdictOf(disposition: string | null | undefined): Verdict {
  if (disposition === "PROVEN_SEVERITY_HELD") return "proven";
  if (disposition === "CONTESTED_NEEDS_HUMAN") return "contested";
  return "unproven";
}

function build(id: string, target: string, startedAt: number, entries: AuditEntry[]): Audit {
  const ends = new Map<string, AuditEntry>();
  for (const entry of entries) {
    if (entry.call && entry.status !== "started") ends.set(entry.call, entry);
  }
  const proofs = new Map<string, Proof>();
  const reviewed = new Set<string>();
  const findings = new Map<string, Finding>();
  const steps: Step[] = [];
  let report: Report | null = null;

  for (const start of entries) {
    if (start.status !== "started" || !start.call) continue;
    const end = ends.get(start.call);
    const args = start.args ?? {};
    steps.push({ key: start.call, at: end?.at ?? start.at, ...describe(start, end) });
    if (end?.status !== "done") continue;

    if (start.tool === "create_proof_of_code_and_test" && end.result?.proof_file) {
      const file = fileName(end.result.proof_file);
      proofs.set(file, {
        file,
        code: args.proof_code ?? "",
        output: end.result.output ?? "",
        passed: end.result.passed === true,
        ran: end.result.ran === true,
      });
    }
    if (start.tool === "verify_finding" && args.finding_title) {
      const file = fileName(args.proof_file);
      if (file) reviewed.add(file);
      const key = args.finding_title.trim().toLowerCase();
      findings.set(key, {
        key,
        title: args.finding_title,
        severity: (args.severity ?? "unrated").toLowerCase(),
        description: args.finding_description ?? "",
        reasoning: end.result?.reasoning ?? "",
        verdict: verdictOf(end.result?.disposition),
        proof: proofs.get(file) ?? null,
      });
    }
    if (start.tool === "generate_report" && end.result?.report_file) {
      report = {
        title: args.title ?? "Audit report",
        markdown: args.report_markdown ?? "",
        file: end.result.report_file,
      };
    }
  }

  for (const proof of proofs.values()) {
    if (!proof.passed || reviewed.has(proof.file)) continue;
    findings.set(`proof:${proof.file}`, {
      key: `proof:${proof.file}`,
      title: proof.file.replace(/(\.t)?\.sol$/, "").replaceAll("_", " "),
      severity: "unrated",
      description: "",
      reasoning: "",
      verdict: "pending",
      proof,
    });
  }

  return {
    id,
    target,
    startedAt,
    report,
    steps,
    findings: [...findings.values()].sort(
      (a, b) => severityRank(a.severity) - severityRank(b.severity),
    ),
  };
}

export function buildAudits(entries: readonly AuditEntry[]): Audit[] {
  const groups: { target: string; startedAt: number; entries: AuditEntry[] }[] = [];
  const owner = new Map<string, (typeof groups)[number]>();
  for (const entry of entries) {
    const last = groups.at(-1);
    if (entry.tool === "audit" || !last) {
      groups.push({ target: entry.target, startedAt: entry.at, entries: [] });
      if (entry.tool === "audit") continue;
    }
    const group = (entry.call && owner.get(entry.call)) || groups.at(-1)!;
    if (entry.call) owner.set(entry.call, group);
    group.entries.push(entry);
  }
  return groups
    .map((group, index) =>
      build(`${group.startedAt}-${index}`, group.target, group.startedAt, group.entries),
    )
    .reverse();
}

export function auditBrief(target: string, path: string | null, scope: string): string {
  const lines = [
    `Security-audit ${target}. The code is at the root of the Codeguard tools: list the contracts, then read them.`,
    scope.trim()
      ? `Scope: ${scope.trim()}`
      : "Scope: every contract that is not an interface, a test, a script or a mock.",
    "Look for ways someone could lose or steal money, or lock it up.",
    "Prove each critical or high finding with create_proof_of_code_and_test, then send it to verify_finding. Report what you cannot prove as unproven, with the reason.",
    "When you are done, write the report with generate_report.",
  ];
  if (path) lines.push(`For a reviewer team run, the workspace is ${path}.`);
  return lines.join("\n\n");
}
