import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import { troubleProvenance } from "./scripts/trouble-copy.mjs";

declare const process: { env: Record<string, string | undefined> };

// Tauri sets TAURI_DEV_HOST when a phone/emulator loads the dev server.
const host = process.env.TAURI_DEV_HOST;

// Read the build process, not a .env file, VITE_* value, URL or runtime option.
for (const name of ["OPHIO_PERSONAL_SIGNING", "OPHIO_PUBLIC_RELEASE"]) {
  const value = process.env[name];
  if (value !== undefined && value !== "0" && value !== "1") throw new Error(`${name} must be 0 or 1`);
}
const personal = process.env.OPHIO_PERSONAL_SIGNING === "1";
if (personal && process.env.OPHIO_PUBLIC_RELEASE === "1") {
  throw new Error("A public build cannot use OPHIO_PERSONAL_SIGNING");
}
const prefix = personal ? "personal" : "standard";
const traces = ["trouble_log_v1", "trouble_batch", "trouble_saved", "diagnostics.trouble.v1", "tap_nothing", "tap_repeated"];

export default defineConfig(({ mode }) => ({
  define: {
    __PERSONAL_BUILD__: personal,
  },
  plugins: [personal || mode === "test" ? troubleProvenance() : false, react(), {
    name: "check-build-mode",
    apply: "build",
    enforce: "post",
    generateBundle(_, bundle) {
      // Check the actual minified code, including lazy chunks. Type declarations
      // and strings in a source map cannot satisfy the personal build check.
      const chunks = Object.values(bundle).filter(item => item.type === "chunk");
      if (!personal) {
        for (const chunk of chunks) {
          for (const [id, module] of Object.entries(chunk.modules)) {
            const source = id.replaceAll("\\", "/").split("/src/diagnostics/trouble/")[1];
            if (source && module.renderedLength > 0) {
              this.error(`Personal module contributed code to ${chunk.fileName}: ${source}`);
            }
          }
        }
      }
      for (const trace of traces) {
        if (chunks.some(chunk => chunk.code.includes(trace)) !== personal) {
          this.error(`Web output disagrees with OPHIO_PERSONAL_SIGNING (${trace})`);
        }
      }
    },
  }],
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 5183 } : undefined,
    watch: { ignored: ["**/src-tauri/**"] },
    // The simulator and its tests read the computer's built-in template Markdown.
    fs: mode === "sim" || mode === "test" ? { allow: [".", "../crates/services/src/schedule_templates"] } : undefined,
  },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  build: {
    target: "es2022",
    sourcemap: mode !== "production",
    // Tauri compresses the code but retains each content-hashed asset path.
    // Keep builds distinguishable even when an APK is packaged on another host.
    rolldownOptions: {
      output: {
        // A simulator source map must not reintroduce removed code as text.
        sourcemapExcludeSources: !personal,
        entryFileNames: `assets/${prefix}-entry-[hash].js`,
        chunkFileNames: `assets/${prefix}-[name]-[hash].js`,
      },
    },
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}", "src-tauri/tests/**/*.test.ts"],
  },
}));
