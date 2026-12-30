import { PageHeader } from "@/components/AppShell";
import { ErrorLine } from "@/components/ErrorLine";
import { Metric } from "@/components/Metric";
import { Section } from "@/components/Section";
import { Skeleton } from "@/components/ui/skeleton";
import { useApi } from "@/lib/api";
import { bytes } from "@/lib/format";

interface Overview {
  version: string;
  upstream: {
    base_url: string;
    key_source: string;
    catalog: { ok: boolean; models?: number; error?: string };
  };
  ffmpeg: { ok: boolean; version?: string; error?: string };
  data: { dir: string; bytes: number };
  videos_in_flight: number;
  keys: { external: number; managed_active: number };
  limits: {
    videos_per_day: number;
    images_per_day: number;
    realtime_minutes_per_day: number;
    realtime_sessions_per_key: number;
  };
  realtime_sessions: { key: string; name: string; model: string; started_at: number }[];
}

export default function OverviewPage() {
  const { data: o, error } = useApi<Overview>("overview");
  return (
    <>
      <PageHeader title="Overview" lede="What the gateway runs on, and how it's doing." />
      <ErrorLine error={error} />
      {!o && !error && <Skeleton className="h-40 w-full" />}
      {o && (
        <>
          <div className="mb-5 grid grid-cols-1 gap-2.5 min-[421px]:grid-cols-2 md:grid-cols-[repeat(auto-fill,minmax(240px,1fr))] md:gap-4">
            <Metric
              label="Token Plan catalog"
              value={o.upstream.catalog.ok ? `${o.upstream.catalog.models} models` : "unreachable"}
              note={o.upstream.catalog.ok ? o.upstream.base_url : o.upstream.catalog.error}
              tone={o.upstream.catalog.ok ? "good" : "bad"}
            />
            <Metric
              label="ffmpeg"
              value={o.ffmpeg.ok ? "available" : "missing"}
              note={o.ffmpeg.ok ? o.ffmpeg.version : o.ffmpeg.error}
              tone={o.ffmpeg.ok ? "good" : "bad"}
            />
            <Metric
              label="Videos in progress"
              value={String(o.videos_in_flight)}
              note="polled until downloaded"
            />
            <Metric
              label="Client keys"
              value={String(o.keys.managed_active + o.keys.external)}
              note={`${o.keys.managed_active} from this UI, ${o.keys.external} from config`}
            />
            <Metric label="Data directory" value={bytes(o.data.bytes)} note={o.data.dir} />
            <Metric
              label="Daily caps per key"
              value={`${o.limits.videos_per_day} videos`}
              note={`${o.limits.images_per_day} images · ${o.limits.realtime_minutes_per_day} realtime minutes`}
            />
            <Metric
              label="Realtime sessions"
              value={String(o.realtime_sessions.length)}
              note={
                o.realtime_sessions.length
                  ? o.realtime_sessions
                      .map((s) => `${s.name} since ${new Date(s.started_at * 1000).toLocaleTimeString()}`)
                      .join(", ")
                  : `live now; up to ${o.limits.realtime_sessions_per_key} per key`
              }
            />
          </div>
          <Section title="Upstream">
            <dl className="grid gap-x-6 gap-y-2 text-sm md:grid-cols-[max-content_1fr]">
              <dt className="text-muted-foreground">Token Plan host</dt>
              <dd className="font-mono break-all">{o.upstream.base_url}</dd>
              <dt className="text-muted-foreground">Upstream key from</dt>
              <dd className="break-words">{o.upstream.key_source}</dd>
              <dt className="text-muted-foreground">Gateway version</dt>
              <dd>{o.version}</dd>
            </dl>
          </Section>
        </>
      )}
    </>
  );
}
