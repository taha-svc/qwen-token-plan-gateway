import { fileURLToPath, URL } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// The gateway that `npm run dev` forwards API calls to (see `make dev`).
const gateway = process.env.TPG_DEV_GATEWAY ?? "http://127.0.0.1:8790";

export default defineConfig({
  // why: the gateway serves the UI under /admin, and every asset URL must carry that prefix.
  base: "/admin/",
  plugins: [react(), tailwindcss()],
  resolve: { alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) } },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    // why: the admin CSP is script-src 'self' with no inline scripts; Vite's preload polyfill
    // would be inlined into index.html, and small assets would become data: URLs.
    modulePreload: { polyfill: false },
    assetsInlineLimit: 0,
    reportCompressedSize: true,
    chunkSizeWarningLimit: 600,
  },
  server: {
    port: 5173,
    strictPort: true,
    proxy: {
      "/admin/api": gateway,
      "/v1": { target: gateway, ws: true },
    },
  },
  test: { environment: "node", include: ["src/**/*.test.ts", "scripts/**/*.test.mjs"] },
});
