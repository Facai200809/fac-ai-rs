/** MAS gateway 地址（服务端 rewrites 代理目标，无 CORS 问题） */
const MAS_GATEWAY_URL = process.env.MAS_GATEWAY_URL || "http://localhost:8080";

/** @type {import('next').NextConfig} */
const nextConfig = {
  async rewrites() {
    return [
      // 浏览器端请求 → Next.js dev server 代理 → MAS gateway（绕过 CORS）
      { source: "/api/mas/:path*", destination: `${MAS_GATEWAY_URL}/:path*` },
    ];
  },
};

export default nextConfig;
