import type { Step } from "react-joyride";

import type { View } from "@/components/app-shell";
import { GENERAL_CHANNEL_ID } from "@/lib/chat";

/**
 * One stop on the guided tour: a spotlight target plus the console view it
 * belongs to, so the controller can switch panes before highlighting.
 *
 * Anchoring strategy: most stops target a **sidebar nav** element
 * (`[data-tour="nav-<view>"]`), which sidesteps the lazy/Suspense race entirely
 * — navigating still swaps the main pane so the operator sees the view, but the
 * spotlight never waits on a code-split chunk. Only the chat composer anchors to
 * content, and Chat is not lazy.
 *
 * A content anchor has to be **addressed**, not just navigated to: a stop that
 * names only its view inherits whatever sub-page was last open there, and a
 * content anchor the remembered sub-page does not render is skipped in silence.
 * Both chat composer stops therefore carry an explicit `sub`.
 *
 * Each nav stop therefore has to name a row that EXISTS. The anchor is
 * `nav-<view>`, not `nav-<label>`, because the two are deliberately allowed to
 * differ — the `chat` view's row says "Room", the `workflows` view's says
 * "Flows" — and an anchor should not move when a word does. What it must track
 * is the nav table (`components/sidebar-navigation.tsx`).
 *
 * ## Rebuilt, not patched, for the four-section sidebar
 *
 * Four of the eight stops this file used to hold pointed at rows that stopped
 * existing: `nav-approvals` and the two Overview stops (Approvals and Overview
 * are chrome in the window's title row now), and `nav-workflows`' stop was
 * titled "Workflows". A missing anchor degrades to a **skipped step** rather
 * than an error — `waitForTarget` below resolves `false` and the tour moves on
 * — so a stale tour does not break, it quietly teaches half the product and
 * nothing reports it. That is why this was rewritten rather than repaired, and
 * why `tour-anchors.test.ts` now asserts every stop's anchor against the nav
 * table instead of trusting the browser to complain.
 *
 * Seven stops, not eight. The Overview stop is gone rather than re-anchored:
 * Overview is not a place you navigate to from the sidebar any more, and a tour
 * that teaches a destination an operator cannot then find is worse than one
 * that leaves it for them to discover where it now lives.
 */
export interface TourStop {
  view: View;
  /** A section's sub-page, when the stop lives inside one (`#/connections/…`). */
  sub?: string;
  target: string;
  title: string;
  body: string;
  placement?: Step["placement"];
}

export const TOUR: TourStop[] = [
  {
    view: "chat",
    target: '[data-tour="sidebar"]',
    placement: "right",
    title: "Welcome to Codeguard",
    body: "This is your audit desk. Audits and Chat come first, then Agents, Work, Workspace, Brain, Automations, Finance and Connections.",
  },
  {
    // Addressed rather than inheriting the last channel: `#general` is present
    // in every company and always writable.
    view: "chat",
    sub: GENERAL_CHANNEL_ID,
    target: '[data-tour="chat-composer"]',
    placement: "top",
    title: "Talk to your agents",
    body: "Ask for an update on an audit or hand off a task in plain language.",
  },
  {
    view: "chat",
    // The conversation list itself — the Room nav row it used to spotlight is
    // gone, and the list is on every route now.
    target: '[data-tour="conversations"]',
    placement: "right",
    title: "Your agents",
    body: "Every channel and direct message is listed here, on every page. Each agent on the desk has one.",
  },
  {
    view: "company",
    target: '[data-tour="nav-company"]',
    placement: "right",
    title: "Agents",
    body: "Who is on the desk and what each agent does. Work, Workspace, Brain and Finance below show what they are doing, the files they keep, what they remember and what it costs.",
  },
  {
    view: "workflows",
    // A row on Company's rail now, not a sidebar row of its own.
    target: '[data-tour="nav-workflows"]',
    placement: "right",
    title: "Automations",
    body: "Turn recurring work into a repeatable flow: a graph of steps your agents run end to end.",
  },
  {
    // The accounts page is `#/connections/apps` since it left the settings
    // rail, so the stop navigates there and spotlights the row that leads to it.
    view: "connections",
    sub: "apps",
    target: '[data-tour="nav-connections"]',
    placement: "right",
    title: "Connect your tools",
    body: "Add tool servers and skills, and check that Claude Code and Codex are signed in on this computer.",
  },
  {
    // Addressed, for the reason the first composer stop above gives.
    view: "chat",
    sub: GENERAL_CHANNEL_ID,
    target: '[data-tour="chat-composer"]',
    placement: "top",
    title: "You're all set",
    body: "That's the tour. Say hi to your agents to get going. You can replay this anytime from Settings.",
  },
];

/**
 * Poll for a step's target to mount. Route swaps and lazy Suspense chunks
 * resolve a tick or two after navigation, so a spotlight can't anchor on the
 * same frame it navigates. Resolves `false` on timeout so a missing anchor
 * degrades to a skipped step instead of wedging the tour. Mirrors OpenHuman's
 * `waitForTarget` (walkthroughSteps.ts).
 */
export function waitForTarget(selector: string, timeoutMs = 5000): Promise<boolean> {
  return new Promise((resolve) => {
    const start = Date.now();
    const tick = () => {
      if (document.querySelector(selector)) {
        resolve(true);
        return;
      }
      if (Date.now() - start > timeoutMs) {
        resolve(false);
        return;
      }
      window.setTimeout(tick, 50);
    };
    tick();
  });
}
