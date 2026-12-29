import type { OpenCompanyClient } from "@/api/client";
import { PageHeader } from "@/components/page-header";
import { LocalHarnesses } from "@/inference/LocalHarnesses";

interface Props {
  client: OpenCompanyClient;
  company: string | null;
}

/** The agents on this computer. Codeguard uses no hosted model provider. */
export function InferenceView({ client, company }: Props) {
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <PageHeader
        title="Local agents"
        width="full"
        description="Codeguard runs on Claude Code and Codex, installed and signed in on this computer."
      />
      <div className="min-h-0 w-full flex-1 space-y-6 overflow-y-auto px-4 py-6">
        <LocalHarnesses client={client} company={company} />
      </div>
    </div>
  );
}
