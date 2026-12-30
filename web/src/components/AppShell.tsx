import { cn } from "cn";
import type { ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { href, type Page } from "@/lib/router";
import { useSession } from "@/lib/session";

const NAV: [Page, string][] = [
  ["overview", "Overview"],
  ["models", "Models"],
  ["playground", "Playground"],
  ["keys", "Keys"],
  ["usage", "Usage"],
  ["videos", "Videos"],
  ["account", "Account"],
];

/** The signed-in frame: header with the brand, the sections (swipeable pills on phones), sign-out. */
export function AppShell({ page, children }: { page: Page; children: ReactNode }) {
  const { username, signOut } = useSession();
  return (
    <>
      <header className="sticky top-0 z-10 flex flex-wrap items-center gap-x-3 gap-y-2 border-b bg-card/85 px-3.5 pt-[max(10px,env(safe-area-inset-top))] backdrop-blur-md backdrop-saturate-150 md:flex-nowrap md:gap-7 md:px-7 md:py-2.5">
        <a
          href={href("overview")}
          className="flex items-center gap-2.5 font-bold tracking-tight whitespace-nowrap"
          aria-label="Qwen Token Plan Gateway, overview"
        >
          <img
            src={`${import.meta.env.BASE_URL}icon.svg`}
            alt=""
            width={28}
            height={28}
            className="rounded-[7px]"
          />
          <span>Qwen Token Plan Gateway</span>
        </a>
        <div className="ml-auto flex items-center gap-1.5 md:order-last">
          <span className="hidden text-sm text-muted-foreground md:inline">{username}</span>
          <Button variant="ghost" size="sm" onClick={signOut}>
            Sign out
          </Button>
        </div>
        <nav
          aria-label="Sections"
          className="-mx-3.5 flex basis-full gap-0.5 overflow-x-auto px-3.5 pb-2.5 [scrollbar-width:none] md:mx-0 md:basis-auto md:flex-1 md:overflow-visible md:p-0"
        >
          {NAV.map(([id, label]) => (
            <a
              key={id}
              href={href(id)}
              aria-current={id === page ? "page" : undefined}
              className={cn(
                "rounded-lg px-3 py-1.5 text-sm whitespace-nowrap text-muted-foreground hover:bg-accent hover:text-foreground",
                id === page &&
                  "bg-primary/12 font-semibold text-primary hover:bg-primary/12 hover:text-primary",
              )}
            >
              {label}
            </a>
          ))}
        </nav>
      </header>
      <main className="mx-auto max-w-[1160px] px-3.5 pt-5 pb-[max(48px,env(safe-area-inset-bottom))] md:px-7 md:pt-8 md:pb-16">
        {children}
      </main>
    </>
  );
}

/** The heading and one-line description at the top of each page. */
export function PageHeader({ title, lede }: { title: string; lede: string }) {
  return (
    <div className="mb-5 md:mb-7">
      <h1 className="text-xl font-bold tracking-tight md:text-2xl">{title}</h1>
      <p className="mt-1 max-w-[70ch] text-muted-foreground">{lede}</p>
    </div>
  );
}
