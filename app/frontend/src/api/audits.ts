import type { CodeguardClient } from "./client";

export interface AuditsStatus {
  current: string | null;
  currentPath: string | null;
  targets: string[];
  busy: boolean;
}

export interface AuditEntry {
  at: number;
  target: string;
  tool: string;
  status: "started" | "done" | "error";
  call?: string;
  args?: Record<string, string>;
  result?: {
    error?: string;
    proof_file?: string | null;
    passed?: boolean;
    ran?: boolean;
    output?: string;
    proof_passed?: boolean;
    disposition?: string | null;
    reasoning?: string | null;
    report_file?: string | null;
  };
}

export interface AuditActivity {
  entries: AuditEntry[];
  next: number;
  more: boolean;
}

const SWITCH_TIMEOUT_MS = 310_000;

export function getAudits(client: CodeguardClient, company: string | null): Promise<AuditsStatus> {
  return client.get(`${client.scopeFor(company)}/audits`);
}

export function getActivity(
  client: CodeguardClient,
  company: string | null,
  after: number,
): Promise<AuditActivity> {
  return client.get(`${client.scopeFor(company)}/audits/activity?after=${after}`);
}

export function selectTarget(
  client: CodeguardClient,
  company: string | null,
  source: string,
): Promise<AuditsStatus> {
  return client.post(
    `${client.scopeFor(company)}/audits/target`,
    { source },
    { timeoutMs: SWITCH_TIMEOUT_MS },
  );
}

export function getReport(
  client: CodeguardClient,
  company: string | null,
  target: string,
  file: string,
): Promise<Blob> {
  const path = `${encodeURIComponent(target)}/reports/${encodeURIComponent(file)}`;
  return client.getBlob(`${client.scopeFor(company)}/audits/${path}`);
}
