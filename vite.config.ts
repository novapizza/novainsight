import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  // The window only loads fonts from files, so none may be put inside the CSS.
  build: { assetsInlineLimit: 0 },
  plugins: [react(), tailwindcss()],
  clearScreen: false, // keep Rust errors on screen during `tauri dev`
  server: { port: 1430, strictPort: true, watch: { ignored: ["**/src-tauri/**", "**/target/**", "**/crates/**"] } },
});
