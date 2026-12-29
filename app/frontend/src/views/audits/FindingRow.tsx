import { useId, useState } from "react";

import { TentMark } from "@/components/tent-mark";
import { cn } from "@/lib/utils";

import type { Finding, Verdict } from "./model";

const VERDICT: Record<Verdict, { label: string; gloss: string }> = {
  proven: {
    label: "Proof passed",
    gloss: "The test ran and passed, and the second reviewer could not break it.",
  },
  contested: {
    label: "Needs a human",
    gloss: "The second reviewer disagreed. A person should decide.",
  },
  unproven: {
    label: "Not proven",
    gloss: "No passing test backs this, so it cannot be reported as critical.",
  },
  pending: {
    label: "Proof passed, review pending",
    gloss: "The test passed. The second reviewer has not ruled yet.",
  },
};

function sentence(text: string): string {
  return text ? text.charAt(0).toUpperCase() + text.slice(1) : text;
}

export function FindingRow({ finding }: { finding: Finding }) {
  const [open, setOpen] = useState(false);
  const panel = useId();
  const verdict = VERDICT[finding.verdict];
  const proof = finding.proof;

  return (
    <li className="border-t" data-testid="finding" data-verdict={finding.verdict}>
      <button
        type="button"
        aria-expanded={open}
        aria-controls={panel}
        onClick={() => setOpen((v) => !v)}
        className="flex w-full items-center gap-4 rounded-lg py-3 text-left hover:bg-rail-hover focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
      >
        <TentMark tone={finding.verdict} stamp={finding.verdict === "proven"} />
        <span className="min-w-0 flex-1">
          <span className="block text-base leading-snug font-semibold break-words">
            {finding.title}
          </span>
          <span className="mt-0.5 block text-sm text-muted-foreground">
            {sentence(finding.severity)}, {verdict.label.toLowerCase()}
          </span>
        </span>
        <span className="shrink-0 text-sm font-medium underline underline-offset-4">
          {open ? "Hide" : "View"}
        </span>
      </button>
      {open && (
        <div id={panel} className="flex flex-col gap-5 pb-6 pl-0 sm:pl-[3.75rem]">
          <p className="text-sm text-ink-secondary">{verdict.gloss}</p>
          {finding.description && (
            <Block title="What is wrong">
              <p className="font-prose text-base leading-relaxed whitespace-pre-wrap">
                {finding.description}
              </p>
            </Block>
          )}
          {finding.reasoning && (
            <Block title="What the second reviewer said">
              <p className="font-prose text-base leading-relaxed whitespace-pre-wrap">
                {finding.reasoning}
              </p>
            </Block>
          )}
          {proof ? (
            <>
              <Block title={`The test: ${proof.file}`}>
                <Code>{proof.code || "The test code was not recorded."}</Code>
              </Block>
              <Block
                title={
                  proof.passed ? "Test output: passed" : proof.ran ? "Test output: failed" : "The test did not run"
                }
              >
                <Code>{proof.output || "No output was recorded."}</Code>
              </Block>
            </>
          ) : (
            <p className="text-sm text-muted-foreground">No test is attached to this finding.</p>
          )}
        </div>
      )}
    </li>
  );
}

function Block({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div>
      <h4 className="mb-1.5 text-sm font-semibold">{title}</h4>
      {children}
    </div>
  );
}

function Code({ children }: { children: string }) {
  return (
    <pre
      tabIndex={0}
      className={cn(
        "max-h-96 overflow-auto rounded-lg bg-brand-700 p-4 font-mono text-[0.8rem] leading-relaxed text-brand-100",
        "dark:bg-brand-900",
      )}
    >
      {children}
    </pre>
  );
}
