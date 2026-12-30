/** An error message next to the control that failed; renders nothing without one. */
export function ErrorLine({ error }: { error: string | Error | null | undefined }) {
  if (!error) return null;
  return (
    <p role="alert" className="text-sm text-destructive">
      {typeof error === "string" ? error : error.message}
    </p>
  );
}
