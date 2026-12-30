import type { ReactNode } from "react";
import { Card, CardContent } from "@/components/ui/card";

/** The centred card with the logo used by setup and sign-in. */
export function AuthCard({ title, children }: { title: string; children: ReactNode }) {
  return (
    <main className="mx-auto mt-[4vh] max-w-[420px] px-3.5 md:mt-[10vh]">
      <Card>
        <CardContent className="px-5 py-6 md:px-7 md:py-7">
          <div className="mb-5 flex flex-col items-center gap-2.5 text-center">
            <img
              src={`${import.meta.env.BASE_URL}icon.svg`}
              alt=""
              width={56}
              height={56}
              className="rounded-[14px] shadow-[0_6px_20px_rgba(79,91,230,0.35)]"
            />
            <strong className="text-lg tracking-tight">Qwen Token Plan Gateway</strong>
          </div>
          <h1 className="mb-3 text-center text-xl font-bold tracking-tight">{title}</h1>
          {children}
        </CardContent>
      </Card>
    </main>
  );
}
