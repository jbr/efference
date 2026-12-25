import { defineConfig } from "vitest/config";

// Separate from vite.config.ts so the build config and test config stay
// independent (trillium-frontend's `vite build` reads vite.config.ts). The
// environment is node; a component test asks for jsdom in its first line.
export default defineConfig({
  test: {
    environment: "node",
    // Each file still has its own globals and module registry, in a vm context of
    // a reused worker process. The default pool starts a process per file, which
    // is most of the suite's time on a two-core runner.
    pool: "vmForks",
    setupFiles: ["./vmGlobals.ts"],
  },
});
