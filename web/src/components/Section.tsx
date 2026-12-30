import type { ReactNode } from "react";
import { Card, CardContent } from "@/components/ui/card";

/** A titled card for one part of a page. */
export function Section({
  title,
  children,
  action,
}: {
  title?: string;
  children: ReactNode;
  action?: ReactNode;
}) {
  return (
    <Card className="mb-5 gap-0 py-0">
      <CardContent className="px-4 py-4 md:px-5 md:py-5">
        {(title || action) && (
          <div className="mb-3 flex items-center justify-between gap-3">
            {title && <h2 className="font-semibold">{title}</h2>}
            {action}
          </div>
        )}
        {children}
      </CardContent>
    </Card>
  );
}
