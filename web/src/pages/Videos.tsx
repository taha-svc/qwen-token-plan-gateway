import { cn } from "cn";
import { useState } from "react";
import { PageHeader } from "@/components/AppShell";
import { ConfirmAction } from "@/components/ConfirmAction";
import { ErrorLine } from "@/components/ErrorLine";
import { Section } from "@/components/Section";
import { SelectField } from "@/components/SelectField";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { api, useApi } from "@/lib/api";
import { dateTime } from "@/lib/format";
import { href, useHashRoute } from "@/lib/router";

interface Video {
  id: string;
  key: string;
  model: string;
  upstream_model: string;
  status: string;
  error: { message: string } | null;
  seconds: string | number;
  size: string;
  prompt: string;
  task_id: string;
  created_at: number;
}

const STATUSES = [
  ["", "All"],
  ["in_progress", "In progress"],
  ["queued", "Queued"],
  ["completed", "Completed"],
  ["failed", "Failed"],
] as const;

const TONE: Record<string, string> = {
  completed: "border-good/50 text-good",
  in_progress: "border-warn/50 text-warn",
  queued: "border-warn/50 text-warn",
  failed: "border-destructive/50 text-destructive",
};

export default function VideosPage() {
  const { params } = useHashRoute();
  const status = STATUSES.some(([s]) => s && s === params.get("status"))
    ? (params.get("status") as string)
    : "";
  const videos = useApi<{ data: Video[]; key_names: Record<string, string> }>(
    `videos${status ? `?status=${status}` : ""}`,
  );
  const [error, setError] = useState<string>();

  async function remove(id: string) {
    try {
      await api(`videos/${encodeURIComponent(id)}`, { method: "DELETE" });
      videos.reload();
    } catch (e) {
      setError((e as Error).message);
    }
  }

  return (
    <>
      <PageHeader
        title="Videos"
        lede="Every video task across all keys. The upstream task id is the only record of a billed job."
      />
      <div className="mb-4 md:w-56">
        <SelectField
          label="Status"
          value={status}
          options={STATUSES}
          onChange={(s) => {
            location.hash = s ? href("videos", { status: s }) : href("videos");
          }}
        />
      </div>
      <ErrorLine error={error ?? videos.error} />
      {videos.data && (
        <Section>
          {videos.data.data.length ? (
            <Table>
              <TableHeader>
                <TableRow>
                  {["Created", "Key", "Model", "Status", "Length", "Prompt", "Upstream task", ""].map((t) => (
                    <TableHead key={t}>{t}</TableHead>
                  ))}
                </TableRow>
              </TableHeader>
              <TableBody>
                {videos.data.data.map((v) => {
                  const running = v.status === "queued" || v.status === "in_progress";
                  return (
                    <TableRow key={v.id}>
                      <TableCell className="min-w-24 whitespace-normal">{dateTime(v.created_at)}</TableCell>
                      <TableCell>{videos.data?.key_names[v.key] ?? v.key}</TableCell>
                      <TableCell className="min-w-28 whitespace-normal">
                        {v.model} → {v.upstream_model}
                      </TableCell>
                      <TableCell>
                        <Badge variant="outline" className={cn(TONE[v.status] ?? "text-muted-foreground")}>
                          {v.status.replace("_", " ")}
                        </Badge>
                        {v.error && <div className="text-xs text-muted-foreground">{v.error.message}</div>}
                      </TableCell>
                      <TableCell>
                        {v.seconds}s · {v.size}
                      </TableCell>
                      <TableCell className="max-w-48 min-w-32 truncate" title={v.prompt}>
                        {v.prompt}
                      </TableCell>
                      <TableCell className="max-w-48 min-w-36 font-mono text-xs break-all whitespace-normal">
                        {v.task_id}
                      </TableCell>
                      <TableCell className="text-right whitespace-nowrap">
                        {v.status === "completed" && (
                          <Button asChild size="sm" variant="outline">
                            <a href={`/admin/api/videos/${encodeURIComponent(v.id)}/content`}>Download</a>
                          </Button>
                        )}
                        <ConfirmAction
                          trigger={
                            <Button size="sm" variant="ghost" className="text-destructive">
                              Delete
                            </Button>
                          }
                          title={`Delete ${v.id}?`}
                          description={
                            running
                              ? "It is still running upstream and is billed anyway; Token Plan can't cancel it."
                              : "The gateway's copy and its record are removed."
                          }
                          confirmLabel="Delete"
                          onConfirm={() => remove(v.id)}
                        />
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          ) : (
            <p className="text-muted-foreground">No videos.</p>
          )}
        </Section>
      )}
    </>
  );
}
