import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";

// FOIMS 前端构建配置：MPA 三入口（登录 / 初始化向导 / 主应用）
// 产物入口文件名保持三入口布局（index / init_index / main），nginx 路由零改动
export default defineConfig({
  plugins: [vue()],

  server: {
    port: 5173,
    // /api 经本机 nginx（443 HTTPS）转发至后端 UDS，开发与生产同为 HTTPS 链路：
    // 浏览器 → Vite(5173) → nginx(443) → axum UDS（nginx 自签证书因此 secure: false）
    // 拓扑画布运行时 fetch /icons/lucide/*.svg，图标位于 public/icons，
    // dev 与 build 均由 Vite 直接提供（生产 nginx /icons/ location 同映射）
    proxy: {
      "/api": {
        target: "https://127.0.0.1",
        secure: false,
        changeOrigin: false
      }
    }
  },

  build: {
    outDir: "dist",
    rollupOptions: {
      input: {
        login: "index.html",
        init: "init_index.html",
        main: "main.html"
      }
    }
  }
});
