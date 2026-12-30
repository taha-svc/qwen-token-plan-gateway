import { Component, type ReactNode } from "react";

/** Keeps a crash in one page from blanking the whole app. */
export class PageBoundary extends Component<{ children: ReactNode }, { error: Error | null }> {
  state = { error: null as Error | null };

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  render() {
    if (this.state.error) {
      return (
        <div role="alert" className="rounded-lg border border-destructive/40 p-4 text-destructive">
          This page failed: {this.state.error.message}
        </div>
      );
    }
    return this.props.children;
  }
}
