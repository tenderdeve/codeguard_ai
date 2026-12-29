import { cn } from "@/lib/utils";

export type TentTone = "proven" | "contested" | "unproven" | "pending" | "brand";

const GLYPH: Record<TentTone, string> = {
  proven: "m9 21 8 8L32 12",
  brand: "m9 21 8 8L32 12",
  contested: "M20 9v15M20 30v1",
  unproven: "m12 12 16 16M28 12 12 28",
  pending: "M11 21h1M20 21h1M29 21h1",
};

export function TentMark({
  tone,
  stamp = false,
  className,
}: {
  tone: TentTone;
  stamp?: boolean;
  className?: string;
}) {
  return (
    <span
      aria-hidden="true"
      data-tone={tone}
      className={cn("tent-mark", stamp && "tent-stamp", className)}
    >
      <svg viewBox="0 0 40 40">
        <path d={GLYPH[tone]} />
      </svg>
    </span>
  );
}
