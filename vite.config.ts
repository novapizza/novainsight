import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false, // keep Rust errors on screen during `tauri dev`
  server: { port: 1430, strictPort: true, watch: { ignored: ["**/src-tauri/**", "**/target/**", "**/crates/**"] } },
});
