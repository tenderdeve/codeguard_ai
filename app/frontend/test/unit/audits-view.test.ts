// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AuditEntry, AuditsStatus } from "@/api/audits";
import type { CodeguardClient } from "@/api/client";
import { ApiError } from "@/api/types";
import { AuditsView, type AuditsViewProps } from "@/views/audits/AuditsView";

const SCOPE = "/api/v1/companies/desk";

const ENTRIES: AuditEntry[] = [
  { at: 100, target: "vault", tool: "audit", status: "done" },
  {
    at: 110,
    target: "vault",
    tool: "create_proof_of_code_and_test",
    status: "started",
    call: "p1",
    args: { filename: "Drain.t.sol", proof_code: "contract DrainTest {}" },
  },
  {
    at: 120,
    target: "vault",
    tool: "create_proof_of_code_and_test",
    status: "done",
    call: "p1",
    result: { proof_file: "test/Drain.t.sol", passed: true, ran: true, output: "[PASS] test_drain()" },
  },
  {
    at: 130,
    target: "vault",
    tool: "verify_finding",
    status: "started",
    call: "v1",
    args: {
      finding_title: "Anyone can drain the vault",
      severity: "Critical",
      finding_description: "The withdraw function skips the balance check.",
      proof_file: "test/Drain.t.sol",
    },
  },
  {
    at: 140,
    target: "vault",
    tool: "verify_finding",
    status: "done",
    call: "v1",
    result: { disposition: "PROVEN_SEVERITY_HELD", reasoning: "Could not break the test." },
  },
  {
    at: 150,
    target: "vault",
    tool: "verify_finding",
    status: "started",
    call: "v2",
    args: { finding_title: "Owner can pause forever", severity: "Medium" },
  },
  {
    at: 160,
    target: "vault",
    tool: "verify_finding",
    status: "done",
    call: "v2",
    result: { disposition: "UNPROVEN", reasoning: "No test." },
  },
  {
    at: 170,
    target: "vault",
    tool: "generate_report",
    status: "started",
    call: "r1",
    args: { title: "Vault audit", report_markdown: "## Summary\n\nOne proven finding." },
  },
  {
    at: 180,
    target: "vault",
    tool: "generate_report",
    status: "done",
    call: "r1",
    result: { report_file: "vault-audit.pdf" },
  },
];

interface Fake {
  client: CodeguardClient;
  log: string[];
  blobs: string[];
}

function fakeClient(options: {
  role?: "admin" | "member";
  status?: AuditsStatus | ApiError;
  entries?: AuditEntry[];
  target?: AuditsStatus | ApiError;
}): Fake {
  const log: string[] = [];
  const blobs: string[] = [];
  const status: AuditsStatus | ApiError = options.status ?? {
    current: "vault",
    currentPath: "/srv/vault",
    targets: ["vault"],
    busy: false,
  };
  const entries = options.entries ?? ENTRIES;
  const client = {
    carriesPlatformBearer: false,
    scopeFor: () => SCOPE,
    get: async (path: string) => {
      if (path === `${SCOPE}/auth/me`) return { id: "u", email: "a@b.test", role: options.role ?? "admin" };
      if (path === `${SCOPE}/audits`) {
        if (status instanceof ApiError) throw status;
        return status;
      }
      if (path.startsWith(`${SCOPE}/audits/activity`)) {
        const after = Number(new URL(path, "http://x").searchParams.get("after"));
        return { entries: entries.slice(after), next: entries.length, more: false };
      }
      throw new Error(`unexpected GET ${path}`);
    },
    post: async (path: string, body: unknown) => {
      log.push(`POST ${path} ${JSON.stringify(body)}`);
      const answer = options.target ?? {
        current: "new-repo",
        currentPath: "/srv/new-repo",
        targets: ["vault", "new-repo"],
        busy: false,
      };
      if (answer instanceof ApiError) throw answer;
      return answer;
    },
    getBlob: async (path: string) => {
      blobs.push(path);
      return new Blob(["%PDF"], { type: "application/pdf" });
    },
  } as unknown as CodeguardClient;
  return { client, log, blobs };
}

let container: HTMLDivElement;
let root: Root;

async function settle() {
  for (let i = 0; i < 6; i++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function render(fake: Fake, props: Partial<AuditsViewProps> = {}) {
  const onSend = props.onSend ?? (async () => {});
  await act(async () => {
    root.render(
      createElement(AuditsView, {
        client: fake.client,
        company: "desk",
        sub: null,
        onNavigate: () => {},
        onOpenChat: () => {},
        messages: [],
        working: [],
        ...props,
        onSend,
      }),
    );
  });
  await settle();
}

function button(name: string, within: ParentNode = document.body): HTMLButtonElement {
  const found = [...within.querySelectorAll<HTMLButtonElement>("button")].find(
    (el) => (el.textContent ?? "").trim() === name,
  );
  if (!found) throw new Error(`no button named "${name}"`);
  return found;
}

function type(el: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = el instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
  Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
}

beforeEach(() => {
  (globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
});

describe("the audits page", () => {
  it("shows each finding with the verdict the record gives it", async () => {
    await render(fakeClient({}));
    const rows = [...container.querySelectorAll<HTMLElement>("[data-testid='finding']")];
    expect(rows.map((row) => row.dataset.verdict)).toEqual(["proven", "unproven"]);
    expect(rows[0].textContent).toContain("Anyone can drain the vault");
    expect(rows[0].textContent).toContain("Critical, proof passed");
    expect(rows[0].querySelector(".tent-mark")?.getAttribute("data-tone")).toBe("proven");
    expect(rows[1].textContent).toContain("Medium, not proven");
    expect(rows[1].querySelector(".tent-mark")?.getAttribute("data-tone")).toBe("unproven");
  });

  it("opens a finding onto its description, the second review and the proof", async () => {
    await render(fakeClient({}));
    const row = container.querySelector<HTMLElement>("[data-testid='finding']")!;
    const toggle = row.querySelector("button")!;
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(row.textContent).not.toContain("contract DrainTest {}");
    act(() => toggle.click());
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(row.textContent).toContain("The withdraw function skips the balance check.");
    expect(row.textContent).toContain("Could not break the test.");
    expect(row.textContent).toContain("contract DrainTest {}");
    expect(row.textContent).toContain("[PASS] test_drain()");
  });

  it("selects the target first and only then briefs the agents", async () => {
    const fake = fakeClient({});
    const onSend = vi.fn(async (text: string) => {
      fake.log.push(`SEND ${text.split("\n")[0]}`);
    });
    await render(fake, { onSend });
    act(() => button("New audit", container).click());
    await settle();
    const address = document.querySelector<HTMLInputElement>("input[inputmode='url']")!;
    act(() => type(address, "https://github.com/acme/new-repo"));
    await act(async () => {
      button("Start audit").click();
    });
    await settle();
    expect(fake.log).toEqual([
      `POST ${SCOPE}/audits/target {"source":"https://github.com/acme/new-repo"}`,
      "SEND Security-audit new-repo. The code is at the root of the Codeguard tools: list the contracts, then read them.",
    ]);
    expect(onSend.mock.calls[0][0]).toContain("the workspace is /srv/new-repo.");
  });

  it("does not brief the agents when the target is refused", async () => {
    const fake = fakeClient({ target: new ApiError(403, "forbidden", "admin only") });
    const onSend = vi.fn(async () => {});
    await render(fake, { onSend });
    act(() => button("New audit", container).click());
    await settle();
    act(() =>
      type(document.querySelector<HTMLInputElement>("input[inputmode='url']")!, "https://example.test/r"),
    );
    await act(async () => {
      button("Start audit").click();
    });
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    expect(document.querySelector("[role='alert']")?.textContent).toContain(
      "Only an admin can start an audit",
    );
  });

  it("will not start from an address that is not https", async () => {
    await render(fakeClient({}));
    act(() => button("New audit", container).click());
    await settle();
    act(() =>
      type(document.querySelector<HTMLInputElement>("input[inputmode='url']")!, "git@github.com:a/b"),
    );
    expect(button("Start audit").disabled).toBe(true);
  });

  it("explains itself where the server has no audit folder", async () => {
    await render(fakeClient({ status: new ApiError(409, "conflict", "no audit folder") }));
    expect(container.textContent).toContain("Audits run on the desk server");
    expect(container.querySelectorAll("[data-testid='finding']")).toHaveLength(0);
    expect(button("New audit", container).disabled).toBe(true);
    expect(button("Open the chat", container)).toBeTruthy();
  });

  it("keeps New audit away from someone who is not an admin", async () => {
    await render(fakeClient({ role: "member" }));
    expect(button("New audit", container).disabled).toBe(true);
    expect(container.textContent).toContain("Only an admin can start an audit");
    expect(container.querySelectorAll("[data-testid='finding']")).toHaveLength(2);
  });

  it("invites a first audit when the record is empty", async () => {
    await render(fakeClient({ entries: [] }));
    expect(container.textContent).toContain("No audits yet");
  });

  it("says when the agents cannot run, in the host's own words", async () => {
    await render(fakeClient({}), {
      agentsProblem: {
        message: "The Anthropic key was rejected.",
        action: { label: "Open LLM settings", href: "#/connections/inference" },
      },
    });
    expect(container.textContent).toContain("The agents need a working key");
    expect(container.textContent).toContain("The Anthropic key was rejected.");
    expect(container.querySelector("a[href='#/connections/inference']")).not.toBeNull();
  });

  it("downloads the report PDF from the audit's own report address", async () => {
    const fake = fakeClient({});
    const made = vi.fn(() => "blob:report");
    const revoked = vi.fn();
    Object.assign(URL, { createObjectURL: made, revokeObjectURL: revoked });
    const clicked: string[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
      clicked.push(`${this.download} ${this.href}`);
    });
    await render(fake);
    expect(container.textContent).toContain("One proven finding.");
    await act(async () => {
      button("Download PDF report", container).click();
    });
    await settle();
    expect(fake.blobs).toEqual([`${SCOPE}/audits/vault/reports/vault-audit.pdf`]);
    expect(clicked).toEqual(["vault-audit.pdf blob:report"]);
    expect(revoked).toHaveBeenCalledWith("blob:report");
  });

  it("sends a message to the desk and clears the box", async () => {
    const onSend = vi.fn(async () => {});
    await render(fakeClient({}), { onSend });
    const box = container.querySelector<HTMLTextAreaElement>("textarea")!;
    act(() => type(box, "Check the oracle too"));
    await act(async () => {
      button("Send message", container).click();
    });
    await settle();
    expect(onSend).toHaveBeenCalledWith("Check the oracle too");
    expect(box.value).toBe("");
  });
});
