import { HttpAgent } from "@ag-ui/client";
import {
  CopilotRuntime,
  ExperimentalEmptyAdapter,
  copilotRuntimeNextJSAppRouterEndpoint,
} from "@copilotkit/runtime";
import { NextRequest } from "next/server";

// MAS gateway chat 端点（服务端→服务端，无 CORS）
const MAS_CHAT_URL = process.env.MAS_GATEWAY_URL
  ? `${process.env.MAS_GATEWAY_URL}/chat`
  : "http://localhost:8080/chat";

// 自定义 fetch 包装器：拦截发往 /chat 的请求，打印实际 threadId（调试期临时）
const debugFetch: typeof fetch = async (url, init) => {
  if (init?.body) {
    try {
      const body = JSON.parse(init.body as string);
      console.log("[DEBUG] /chat 请求体:", JSON.stringify({
        threadId: body.threadId,
        runId: body.runId,
        messageCount: body.messages?.length,
        headers: Object.keys(init.headers || {}),
      }));
    } catch {
      console.log("[DEBUG] /chat body (非 JSON):", init.body);
    }
  }
  return fetch(url, init);
};

const agent = new HttpAgent({
  url: MAS_CHAT_URL,
  fetch: debugFetch,
});

const runtime = new CopilotRuntime({
  agents: {
    mas_agent: agent,
  },
});

export async function POST(req: NextRequest) {
  // 打印浏览器请求的关键字段（调试期临时）
  const cloned = req.clone();
  const body = await cloned.json().catch(() => ({}));
  console.log("[DEBUG] 浏览器→runtime 完整请求:", JSON.stringify(body));

  const { handleRequest } = copilotRuntimeNextJSAppRouterEndpoint({
    runtime,
    serviceAdapter: new ExperimentalEmptyAdapter(),
    endpoint: "/api/copilotkit",
  });
  return handleRequest(req);
}
