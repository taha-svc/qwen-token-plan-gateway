import { cloneElement, type ReactElement, type ReactNode, useId, useRef } from "react";
import { Button } from "@/components/ui/button";

/**
 * A button that asks before doing something that can't be undone (revoking a key, deleting a
 * video, starting a billed job); `onConfirm` runs only after the confirm button.
 *
 * why: a native <dialog> rather than Radix's AlertDialog. Radix locks page scrolling by injecting
 * a <style> element, which the admin CSP (style-src 'self') blocks; showModal() gives the modal
 * behaviour, focus trap and Escape to close natively.
 */
export function ConfirmAction({
  trigger,
  title,
  description,
  confirmLabel,
  destructive = true,
  onConfirm,
}: {
  trigger: ReactElement<{ onClick?: () => void }>;
  title: string;
  description: ReactNode;
  confirmLabel: string;
  destructive?: boolean;
  onConfirm: () => void | Promise<void>;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  const descriptionId = useId();
  return (
    <>
      {cloneElement(trigger, { onClick: () => dialog.current?.showModal() })}
      <dialog
        ref={dialog}
        role="alertdialog"
        aria-labelledby={titleId}
        aria-describedby={descriptionId}
        className="m-auto w-[calc(100%-2rem)] max-w-md rounded-xl border bg-card p-6 text-card-foreground shadow-lg backdrop:bg-black/50"
      >
        <h2 id={titleId} className="text-lg font-semibold">
          {title}
        </h2>
        <p id={descriptionId} className="mt-2 text-sm text-muted-foreground">
          {description}
        </p>
        <div className="mt-6 flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
          <Button variant="outline" onClick={() => dialog.current?.close()}>
            Cancel
          </Button>
          <Button
            variant={destructive ? "destructive" : "default"}
            onClick={() => {
              dialog.current?.close();
              void onConfirm();
            }}
          >
            {confirmLabel}
          </Button>
        </div>
      </dialog>
    </>
  );
}
