/**
 * The playground: try each API with a real request. Calls go through /admin/api/playground with
 * the OpenAI SDK (lib/openai.ts), so they run the real /v1 handlers under the "admin-playground"
 * label: they spend Token Plan credits and count under Usage like any other key.
 *
 * This file is its own lazy chunk (App's route table), so the SDK loads only here.
 */
import { Loader2 } from "lucide-react";
import { type ComponentType, lazy, Suspense, useEffect, useMemo, useState } from "react";
import { PageHeader } from "@/components/AppShell";
import { ErrorLine } from "@/components/ErrorLine";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { type Catalog, type Family, loadCatalog } from "@/lib/catalog";
import { playgroundClient } from "@/lib/openai";
import { replaceParams, useHashRoute } from "@/lib/router";
import { PlaygroundCtx, type SpeechClip } from "./context";

/** What every tab gets: its catalog family, the deep-linked model, and the page's params. */
export interface TabProps {
  family: Family;
  wanted: string | null;
  params: URLSearchParams;
}

// Each tab is its own chunk, loaded the first time it's opened: the markdown stack comes with
// Chat and the audio code with Voice, while the SDK they share stays in this one.
const TABS: [id: string, title: string, component: ComponentType<TabProps>][] = [
  ["chat", "Chat", lazy(() => import("./chat/Chat"))],
  ["realtime", "Voice", lazy(() => import("./voice/Voice"))],
  ["speech", "Speech", lazy(() => import("./Speech"))],
  ["transcription", "Transcription", lazy(() => import("./Transcription"))],
  ["image", "Image", lazy(() => import("./Image"))],
  ["decision", "Decision", lazy(() => import("./Decision"))],
  ["video", "Video", lazy(() => import("./Video"))],
];

const tabFor = (api: string | null) => (TABS.some(([id]) => id === api) ? (api as string) : "chat");

export default function PlaygroundPage() {
  const { params } = useHashRoute();
  const api = params.get("api");
  const [active, setActive] = useState(() => tabFor(api));
  const [catalog, setCatalog] = useState<Catalog>();
  const [error, setError] = useState<Error>();
  const [lastClip, setLastClip] = useState<SpeechClip | null>(null);
  // Tabs opened so far; they stay mounted so switching back keeps their state.
  const [opened, setOpened] = useState(() => new Set([tabFor(api)]));
  // The deep-linked model goes to the tab that was linked, once.
  const [linked] = useState(() => ({ tab: tabFor(api), model: params.get("model") }));

  useEffect(() => {
    setActive(tabFor(api));
  }, [api]);
  useEffect(() => {
    setOpened((tabs) => (tabs.has(active) ? tabs : new Set(tabs).add(active)));
  }, [active]);
  useEffect(() => {
    loadCatalog().then(setCatalog, setError);
  }, []);

  const playground = useMemo(
    () => ({
      client: playgroundClient(),
      family: (id: string): Family =>
        catalog?.families.find((f) => f.id === id) ?? {
          id,
          title: id,
          method: "POST",
          endpoint: "",
          summary: "",
          notes: [],
          usage: null,
          playground: true,
          examples: null,
          models: [],
        },
      lastClip,
      setLastClip,
    }),
    [catalog, lastClip],
  );

  const choose = (id: string) => {
    setActive(id);
    // Keep the address in step without a navigation (and without remounting the tabs).
    replaceParams("playground", { api: id });
  };

  return (
    <>
      <PageHeader
        title="Playground"
        lede={
          'Try each API with a real request. Every call spends Token Plan credits and counts under Usage as "Admin playground".'
        }
      />
      <ErrorLine error={error} />
      {catalog && (
        <PlaygroundCtx.Provider value={playground}>
          <Tabs value={active} onValueChange={choose}>
            <div className="-mx-3.5 overflow-x-auto px-3.5 pb-1 md:mx-0 md:px-0">
              <TabsList aria-label="APIs">
                {TABS.map(([id, title]) => (
                  <TabsTrigger key={id} value={id}>
                    {title}
                  </TabsTrigger>
                ))}
              </TabsList>
            </div>
            {TABS.map(([id, , Tab]) => (
              // Once opened, a tab stays mounted for the page's life, so it keeps its state (a
              // chat, a result) while the user looks at another one; leaving the playground drops
              // it all.
              <TabsContent key={id} value={id} forceMount className="mt-3 data-[state=inactive]:hidden">
                {opened.has(id) && (
                  <Suspense
                    fallback={
                      <Loader2 className="size-5 animate-spin text-muted-foreground" aria-label="Loading" />
                    }
                  >
                    <Tab
                      family={playground.family(id)}
                      wanted={linked.tab === id ? linked.model : null}
                      params={params}
                    />
                  </Suspense>
                )}
              </TabsContent>
            ))}
          </Tabs>
        </PlaygroundCtx.Provider>
      )}
    </>
  );
}
