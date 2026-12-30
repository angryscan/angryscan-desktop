import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

const devOrigin = "http://127.0.0.1:5173";
const devApiTarget = process.env.ADS_DEV_API_URL || "http://127.0.0.1:8765";
const targetOrigin = new URL(devApiTarget).origin;

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    host: "127.0.0.1",
    port: 5173,
    strictPort: true,
    proxy: {
      "/api": {
        target: devApiTarget,
        changeOrigin: true,
        configure(proxy) {
          proxy.on("proxyReq", (proxyReq, req) => {
            if (req.headers.origin === devOrigin) {
              proxyReq.setHeader("origin", targetOrigin);
            }
          });
        },
      },
      "/internal": {
        target: devApiTarget,
        changeOrigin: true,
      },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test/setup.ts"],
  },
});
