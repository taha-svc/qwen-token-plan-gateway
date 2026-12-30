import { CopyButton } from "@/components/CopyButton";

/** A labelled block of code with a copy button. Text only: nothing in it is ever parsed as HTML. */
export function CodeBlock({ code, label }: { code: string; label?: string }) {
  return (
    <div className="mt-3">
      <div className="mb-1.5 flex items-center justify-between gap-2">
        {label && <span className="text-sm text-muted-foreground">{label}</span>}
        <CopyButton text={code} />
      </div>
      <pre className="overflow-x-auto rounded-lg border bg-muted p-3 font-mono text-[13px] leading-relaxed md:text-sm">
        <code>{code}</code>
      </pre>
    </div>
  );
}
