import { defineConfig } from "vitest/config";

// Vitest empties every stylesheet a test imports; the contrast test reads the theme tokens.
export default defineConfig({ test: { css: { include: [/(?:tokens|themes|look)\.css/u] } } });
