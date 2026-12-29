import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";

import {
  getActivity,
  getAudits,
  getReport,
  type AuditEntry,
  type AuditsStatus,
} from "@/api/audits";
import type { CodeguardClient } from "@/api/client";
import { ApiError } from "@/api/types";
import { Markdown } from "@/components/markdown";
import { PageHeader } from "@/components/page-header";
import { TentMark } from "@/components/tent-mark";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { useCanManage } from "@/hooks/use-can-manage";
import { startVisiblePolling } from "@/lib/visible-poll";
import { cn } from "@/lib/utils";

import { FindingRow } from "./FindingRow";
import { NewAuditDialog } from "./NewAuditDialog";
import { buildAudits, type Audit, type Step } from "./model";

const POLL_MS = 2000;

export interface DeskMessage {
  id: string;
  who: string;
  text: string;
  at: number;
  mine: boolean;
}

export interface AuditsViewProps {
  client: CodeguardClient;
  company: string | null;
  sub: string | null;
  onNavigate: (auditId?: string) => void;
  onOpenChat: () => void;
  onSend: (text: string) => Promise<void>;
  messages: DeskMessage[];
  working: string[];
  agentsProblem?: { message: string; action?: { label: string; href: string } } | null;
}

type Load = "loading" | "ready" | "unavailable" | "error";

function when(at: number): string {
  const ms = at < 1e12 ? at * 1000 : at;
  return new Date(ms).toLocaleString(undefined, {
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function summary(audit: Audit): string {
  const proven = audit.findings.filter((f) => f.verdict === "proven").length;
  if (audit.findings.length === 0) return audit.report ? "Report ready" : "No findings yet";
  const total = `${audit.findings.length} finding${audit.findings.length === 1 ? "" : "s"}`;
  return proven ? `${total}, ${proven} proven` : total;
}

export function AuditsView({
  client,
  company,
  sub,
  onNavigate,
  onOpenChat,
  onSend,
  messages,
  working,
  agentsProblem = null,
}: AuditsViewProps) {
  const canStart = useCanManage(client, company);
  const [load, setLoad] = useState<Load>("loading");
  const [error, setError] = useState("");
  const [status, setStatus] = useState<AuditsStatus | null>(null);
  const [entries, setEntries] = useState<AuditEntry[]>([]);
  const [dialogOpen, setDialogOpen] = useState(false);
  const cursor = useRef(0);
  const busy = useRef(false);

  const refresh = useCallback(async () => {
    if (busy.current) return;
    busy.current = true;
    try {
      setStatus(await getAudits(client, company));
      let more = true;
      while (more) {
        const page = await getActivity(client, company, cursor.current);
        more = page.more && page.next > cursor.current;
        cursor.current = page.next;
        if (page.entries.length) setEntries((prev) => [...prev, ...page.entries]);
      }
      setLoad("ready");
    } catch (err) {
      if (err instanceof ApiError && err.status === 409) setLoad("unavailable");
      else {
        setError(err instanceof Error ? err.message : "The desk did not answer.");
        setLoad((prev) => (prev === "ready" ? "ready" : "error"));
      }
    } finally {
      busy.current = false;
    }
  }, [client, company]);

  useEffect(() => {
    cursor.current = 0;
    setEntries([]);
    setStatus(null);
    setLoad("loading");
    void refresh();
    return startVisiblePolling(() => void refresh(), POLL_MS);
  }, [refresh]);

  const audits = useMemo(() => buildAudits(entries), [entries]);
  const selected = audits.find((a) => a.id === sub) ?? audits[0] ?? null;
  const live = selected !== null && selected === audits[0];

  const dialog = (
    <NewAuditDialog
      open={dialogOpen}
      onOpenChange={setDialogOpen}
      client={client}
      company={company}
      status={status}
      onSend={onSend}
      onStarted={(next) => {
        setStatus(next);
        onNavigate();
        void refresh();
      }}
    />
  );

  const startButton = (
    <Button
      size="lg"
      onClick={() => setDialogOpen(true)}
      disabled={load !== "ready" || status?.busy === true || !canStart}
    >
      New audit
    </Button>
  );

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="audits-view">
      <PageHeader
        title="Audits"
        description={
          status?.current
            ? `The desk is set up on ${status.current}.`
            : "A team of agents reads the code and proves each serious bug with a test that runs."
        }
        actions={startButton}
      />
      {dialog}
      {load === "ready" && (agentsProblem || !canStart || status?.busy) && (
        <div className="flex flex-col gap-1 border-b bg-muted px-4 py-3 text-sm" role="status">
          {agentsProblem && (
            <p>
              <strong className="font-semibold">The agents need a working key. </strong>
              {agentsProblem.message}{" "}
              {agentsProblem.action && (
                <a className="font-medium underline underline-offset-4" href={agentsProblem.action.href}>
                  {agentsProblem.action.label}
                </a>
              )}
            </p>
          )}
          {!canStart && <p>Only an admin can start an audit. You can still read every audit here.</p>}
          {canStart && status?.busy && (
            <p>An audit is running. You can start the next one when it finishes.</p>
          )}
        </div>
      )}
      {load === "loading" && (
        <p className="p-6 text-sm text-muted-foreground" role="status">
          Loading audits
        </p>
      )}
      {load === "unavailable" && (
        <Notice
          title="Audits run on the desk server"
          body="This app has no audit folder, so it cannot start or show audits. Open the desk in a browser at the address your team uses, or start the server with an audit folder. Chat, agents and everything else work as usual here."
          action={{ label: "Open the chat", onClick: onOpenChat }}
        />
      )}
      {load === "error" && (
        <Notice
          title="Could not load the audits"
          body={error}
          action={{ label: "Try again", onClick: () => void refresh() }}
        />
      )}
      {load === "ready" && audits.length === 0 && (
        <div className="mx-auto flex w-full max-w-xl flex-col items-start gap-4 px-6 py-16">
          <TentMark tone="pending" className="h-16 w-14" />
          <h2 className="font-display text-3xl leading-none">No audits yet</h2>
          <p className="font-prose text-base leading-relaxed text-ink-secondary">
            Point the desk at a repository. The agents read the contracts, write a test for each
            serious bug, and a second reviewer checks it. A bug without a passing test is never
            reported as critical.
          </p>
          {startButton}
        </div>
      )}
      {load === "ready" && audits.length > 0 && selected && (
        <div className="flex min-h-0 flex-1 flex-col lg:flex-row">
          <nav
            aria-label="Audits"
            className="shrink-0 border-b lg:w-64 lg:overflow-y-auto lg:border-r lg:border-b-0"
          >
            <ul className="flex gap-1 overflow-x-auto p-2 lg:flex-col lg:overflow-visible lg:p-3">
              {audits.map((audit, index) => (
                <li key={audit.id} className="shrink-0">
                  <button
                    type="button"
                    aria-current={audit === selected ? "page" : undefined}
                    onClick={() => onNavigate(index === 0 ? undefined : audit.id)}
                    className={cn(
                      "flex w-full min-w-40 flex-col rounded-lg px-3 py-2 text-left transition-colors",
                      audit === selected
                        ? "bg-rail-selected text-rail-selected-foreground"
                        : "hover:bg-rail-hover",
                    )}
                  >
                    <span className="truncate text-sm font-semibold">{audit.target}</span>
                    <span
                      className={cn(
                        "truncate text-xs",
                        audit === selected ? "opacity-85" : "text-muted-foreground",
                      )}
                    >
                      {when(audit.startedAt)}, {summary(audit).toLowerCase()}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </nav>
          <div className="min-h-0 min-w-0 flex-1 overflow-y-auto">
            <AuditDetail
              key={selected.id}
              audit={selected}
              live={live}
              running={live && status?.busy === true}
              client={client}
              company={company}
              messages={messages}
              working={working}
              onSend={onSend}
              onOpenChat={onOpenChat}
            />
          </div>
        </div>
      )}
    </div>
  );
}

function Notice({
  title,
  body,
  action,
}: {
  title: string;
  body: string;
  action?: { label: string; onClick: () => void } | false;
}) {
  return (
    <div className="mx-auto w-full max-w-xl px-6 py-10" role="status">
      <h2 className="font-display text-2xl leading-tight">{title}</h2>
      <p className="mt-2 font-prose text-base leading-relaxed text-ink-secondary">{body}</p>
      {action && (
        <Button variant="outline" size="lg" className="mt-4" onClick={action.onClick}>
          {action.label}
        </Button>
      )}
    </div>
  );
}

const STEP_TONE: Record<Step["state"], string> = {
  running: "bg-foreground",
  done: "bg-border",
  passed: "bg-primary",
  failed: "bg-destructive",
};

const LATEST_STEPS = 7;

function AuditDetail({
  audit,
  live,
  running,
  client,
  company,
  messages,
  working,
  onSend,
  onOpenChat,
}: {
  audit: Audit;
  live: boolean;
  running: boolean;
  client: CodeguardClient;
  company: string | null;
  messages: DeskMessage[];
  working: string[];
  onSend: (text: string) => Promise<void>;
  onOpenChat: () => void;
}) {
  const [allSteps, setAllSteps] = useState(false);
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [downloading, setDownloading] = useState(false);
  const steps = allSteps ? audit.steps : audit.steps.slice(-LATEST_STEPS);
  const recent = messages.slice(-3);

  async function send() {
    const text = draft.trim();
    if (!text || sending) return;
    setSending(true);
    try {
      await onSend(text);
      setDraft("");
    } catch (err) {
      toast.error("Message not sent", {
        description: err instanceof Error ? err.message : undefined,
      });
    } finally {
      setSending(false);
    }
  }

  async function download() {
    if (!audit.report || downloading) return;
    setDownloading(true);
    try {
      const blob = await getReport(client, company, audit.target, audit.report.file);
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = audit.report.file.split("/").pop() || "audit-report.pdf";
      document.body.appendChild(link);
      link.click();
      link.remove();
      URL.revokeObjectURL(url);
    } catch (err) {
      toast.error("Could not download the report", {
        description: err instanceof Error ? err.message : undefined,
      });
    } finally {
      setDownloading(false);
    }
  }

  return (
    <article className="mx-auto flex w-full max-w-5xl flex-col gap-10 px-4 py-6 sm:px-8 sm:py-8">
      <header>
        <h2 className="font-display text-3xl leading-none break-words sm:text-4xl">
          {audit.target}
        </h2>
        <p className="mt-2 text-sm text-muted-foreground">
          Started {when(audit.startedAt)}
          {running ? ". Running now." : live ? "." : ". An earlier audit."}
        </p>
      </header>

      <section
        aria-labelledby="audit-live"
        className="dark grid gap-x-10 gap-y-6 rounded-lg bg-chrome p-5 text-foreground sm:p-7 lg:grid-cols-2"
      >
        <div className="min-w-0">
          <h3 id="audit-live" className="text-lg font-semibold">
            {live ? "What the desk is doing" : "What the desk did"}
          </h3>
          {live && working.length > 0 && (
            <p className="mt-1 text-sm text-primary" role="status">
              Working now: {working.join(", ")}
            </p>
          )}
          {audit.steps.length === 0 ? (
            <p className="mt-3 text-sm text-muted-foreground">
              {running ? "The agents are getting started." : "No steps were recorded."}
            </p>
          ) : (
            <ol className="mt-3 flex flex-col" aria-live={live ? "polite" : undefined}>
              {steps.map((step) => (
                <li key={step.key} className="flex items-start gap-3 py-1.5 text-sm">
                  <span
                    aria-hidden="true"
                    className={cn(
                      "mt-1 h-3.5 w-3 shrink-0 [clip-path:polygon(17%_0,83%_0,100%_100%,0_100%)]",
                      STEP_TONE[step.state],
                      step.state === "running" && "motion-safe:animate-pulse",
                    )}
                  />
                  <span className="min-w-0 flex-1 break-words">
                    {step.text}
                    {step.state === "running" && (
                      <span className="text-muted-foreground"> (in progress)</span>
                    )}
                    {step.state === "failed" && <span className="sr-only"> (failed)</span>}
                  </span>
                </li>
              ))}
            </ol>
          )}
          {audit.steps.length > LATEST_STEPS && (
            <Button
              variant="link"
              className="mt-2 h-auto p-0 underline underline-offset-4"
              aria-expanded={allSteps}
              onClick={() => setAllSteps((v) => !v)}
            >
              {allSteps ? "Show the latest steps only" : `Show all ${audit.steps.length} steps`}
            </Button>
          )}
        </div>

        {live ? (
          <div className="flex min-w-0 flex-col">
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <h3 className="text-lg font-semibold">Latest from the desk</h3>
              <Button
                variant="link"
                className="h-auto p-0 underline underline-offset-4"
                onClick={onOpenChat}
              >
                Open the full chat
              </Button>
            </div>
            {recent.length === 0 ? (
              <p className="mt-3 text-sm text-muted-foreground">No messages yet.</p>
            ) : (
              <ul className="mt-3 flex flex-col gap-3">
                {recent.map((message) => (
                  <li key={message.id}>
                    <span className="text-sm font-semibold">
                      {message.mine ? "You" : message.who}
                    </span>
                    <p className="line-clamp-3 font-prose text-[0.95rem] leading-snug whitespace-pre-wrap text-ink-secondary">
                      {message.text}
                    </p>
                  </li>
                ))}
              </ul>
            )}
            <form
              className="mt-auto flex flex-col gap-2 pt-5"
              onSubmit={(event) => {
                event.preventDefault();
                void send();
              }}
            >
              <label className="text-sm font-medium">
                Message the desk
                <Textarea
                  value={draft}
                  onChange={(event) => setDraft(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) void send();
                  }}
                  rows={2}
                  placeholder="Ask a question or steer the audit"
                  className="mt-1"
                />
              </label>
              <Button type="submit" size="lg" className="self-start" disabled={!draft.trim() || sending}>
                {sending ? "Sending" : "Send message"}
              </Button>
            </form>
          </div>
        ) : (
          <p className="text-sm text-muted-foreground">
            This is an earlier audit. Its messages are in the full chat.{" "}
            <Button
              variant="link"
              className="h-auto p-0 underline underline-offset-4"
              onClick={onOpenChat}
            >
              Open the full chat
            </Button>
          </p>
        )}
      </section>

      <section aria-labelledby="audit-findings">
        <h3 id="audit-findings" className="text-lg font-semibold">
          Findings
        </h3>
        {audit.findings.length === 0 ? (
          <p className="mt-2 text-sm text-muted-foreground">
            {running
              ? "Nothing proven yet. A finding appears here once its test has run."
              : "This audit recorded no findings."}
          </p>
        ) : (
          <ul className="mt-3 border-b">
            {audit.findings.map((finding) => (
              <FindingRow key={finding.key} finding={finding} />
            ))}
          </ul>
        )}
      </section>

      <section aria-labelledby="audit-report">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <h3 id="audit-report" className="text-lg font-semibold">
            Report
          </h3>
          {audit.report && (
            <Button size="lg" onClick={() => void download()} disabled={downloading}>
              {downloading ? "Preparing the PDF" : "Download PDF report"}
            </Button>
          )}
        </div>
        {audit.report ? (
          <div className="mt-3 rounded-lg border bg-card p-5 sm:p-8">
            <h4 className="font-display mb-4 text-2xl leading-tight">{audit.report.title}</h4>
            <Markdown className="font-prose prose-base">{audit.report.markdown}</Markdown>
          </div>
        ) : (
          <p className="mt-2 text-sm text-muted-foreground">
            {running
              ? "The desk writes the report when the audit is done."
              : "No report was written for this audit."}
          </p>
        )}
      </section>
    </article>
  );
}
