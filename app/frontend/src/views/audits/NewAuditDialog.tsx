import { useEffect, useId, useState } from "react";

import { selectTarget, type AuditsStatus } from "@/api/audits";
import type { CodeguardClient } from "@/api/client";
import { ApiError } from "@/api/types";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";

import { auditBrief } from "./model";

type From = "git" | "desk";

export function startError(err: unknown): string {
  if (err instanceof ApiError) {
    if (err.status === 403) return "Only an admin can start an audit. Ask the desk owner.";
    if (err.status === 409) return "An audit is already running. Wait for it to finish, then try again.";
    return err.message;
  }
  return err instanceof Error ? err.message : "The audit could not be started.";
}

export function NewAuditDialog({
  open,
  onOpenChange,
  client,
  company,
  status,
  onSend,
  onStarted,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  client: CodeguardClient;
  company: string | null;
  status: AuditsStatus | null;
  onSend: (text: string) => Promise<void>;
  onStarted: (status: AuditsStatus) => void;
}) {
  const targets = status?.targets ?? [];
  const [from, setFrom] = useState<From>("git");
  const [address, setAddress] = useState("");
  const [target, setTarget] = useState("");
  const [scope, setScope] = useState("");
  const [phase, setPhase] = useState<"idle" | "fetching" | "briefing">("idle");
  const [error, setError] = useState("");
  const ids = useId();

  useEffect(() => {
    if (!open) return;
    setError("");
    setPhase("idle");
    setTarget((prev) => prev || status?.current || targets[0] || "");
  }, [open]); // eslint-disable-line react-hooks/exhaustive-deps

  const source = from === "git" ? address.trim() : target;
  const validGit = /^https:\/\/\S+$/.test(address.trim());
  const ready = from === "git" ? validGit : Boolean(target);
  const working = phase !== "idle";

  async function start() {
    if (!ready || working) return;
    setError("");
    setPhase("fetching");
    try {
      const next = await selectTarget(client, company, source);
      setPhase("briefing");
      await onSend(auditBrief(next.current ?? source, next.currentPath, scope));
      onStarted(next);
      onOpenChange(false);
      setAddress("");
      setScope("");
    } catch (err) {
      setError(startError(err));
    } finally {
      setPhase("idle");
    }
  }

  return (
    <Dialog open={open} onOpenChange={(next) => !working && onOpenChange(next)}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="font-display text-2xl">New audit</DialogTitle>
          <DialogDescription>
            Choose the code. The desk fetches it, then the agents start reading.
          </DialogDescription>
        </DialogHeader>
        <form
          className="flex flex-col gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            void start();
          }}
        >
          <fieldset className="flex flex-col gap-2" disabled={working}>
            <legend className="mb-2 text-sm font-semibold">Where is the code?</legend>
            <div className="flex flex-wrap gap-2">
              {(
                [
                  ["git", "A git address"],
                  ["desk", "Code already on the desk"],
                ] as const
              ).map(([value, label]) => (
                <label
                  key={value}
                  className="cursor-pointer rounded-lg border-[1.5px] border-input px-3 py-2 text-sm has-checked:border-primary has-checked:bg-primary has-checked:text-primary-foreground has-focus-visible:ring-3 has-focus-visible:ring-ring/60 has-disabled:cursor-default has-disabled:opacity-55"
                >
                  <input
                    type="radio"
                    name={`${ids}-from`}
                    value={value}
                    checked={from === value}
                    disabled={value === "desk" && targets.length === 0}
                    onChange={() => setFrom(value)}
                    className="sr-only"
                  />
                  {label}
                </label>
              ))}
            </div>
          </fieldset>
          {from === "git" ? (
            <label className="text-sm font-medium">
              Git address
              <Input
                value={address}
                onChange={(event) => setAddress(event.target.value)}
                placeholder="https://github.com/owner/repository"
                inputMode="url"
                autoComplete="off"
                spellCheck={false}
                disabled={working}
                aria-describedby={`${ids}-git`}
                className="mt-1"
              />
              <span id={`${ids}-git`} className="mt-1 block text-xs font-normal text-muted-foreground">
                A public https address. Fetching a large repository can take a few minutes.
              </span>
            </label>
          ) : (
            <label className="text-sm font-medium">
              Code on the desk
              <select
                value={target}
                onChange={(event) => setTarget(event.target.value)}
                disabled={working}
                className="mt-1 block h-9 w-full rounded-lg border border-input bg-background px-2 text-sm"
              >
                {targets.map((name) => (
                  <option key={name} value={name}>
                    {name}
                  </option>
                ))}
              </select>
            </label>
          )}
          <label className="text-sm font-medium">
            What to look at (optional)
            <Textarea
              value={scope}
              onChange={(event) => setScope(event.target.value)}
              rows={2}
              disabled={working}
              placeholder="Leave empty to audit every contract"
              className="mt-1"
            />
          </label>
          <p className="text-sm text-muted-foreground">
            The audit runs on the desk owner's Anthropic key.
          </p>
          {error && (
            <p role="alert" className="text-sm font-medium text-destructive">
              {error}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" size="lg" disabled={working} onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" size="lg" disabled={!ready || working}>
              {phase === "fetching" ? "Fetching the code" : phase === "briefing" ? "Briefing the agents" : "Start audit"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
