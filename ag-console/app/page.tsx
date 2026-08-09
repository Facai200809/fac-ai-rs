"use client";

import { useState, useEffect, useCallback } from "react";
import { CopilotKit } from "@copilotkit/react-core";
import { useInterrupt } from "@copilotkit/react-core/v2";
import { CopilotChat } from "@copilotkit/react-ui";

// ── 常量 ────────────────────────────────────────────────

/** MAS gateway 代理路径（Next.js rewrites: /api/mas/* → gateway） */
const MAS_API = "/api/mas";

/** conversation.model 占位值——后端 CreateConversationRequest 必填，但 worker 实际使用的模型由全局配置 [agent.llm] 决定，此字段仅作为元数据存储，不影响推理 */
const CONVERSATION_MODEL_PLACEHOLDER = "";

/** localStorage 存储 key */
const STORAGE_KEY = "mas_console_auth";

// ── 类型 ────────────────────────────────────────────────

interface MasUser {
  id: string;
  username: string;
  role: string;
}

interface AuthState {
  token: string;
  user: MasUser;
}

interface Conversation {
  id: string;
  title: string;
  model: string;
}

// ── 登录表单 ──────────────────────────────────────────────

function LoginForm({ onLogin }: { onLogin: (auth: AuthState) => void }) {
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setLoading(true);
    setError("");

    try {
      const res = await fetch(`${MAS_API}/auth/login`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ username, password }),
      });

      if (!res.ok) {
        const data = await res.json().catch(() => ({}));
        throw new Error(
          data.error || data.message || `登录失败 (${res.status})`,
        );
      }

      const data = await res.json();
      onLogin({ token: data.token, user: data.user });
    } catch (err) {
      setError(err instanceof Error ? err.message : "网络错误");
    } finally {
      setLoading(false);
    }
  };

  return (
    <div className="flex items-center justify-center min-h-screen bg-gradient-to-b from-slate-800 to-slate-900">
      <form
        onSubmit={handleSubmit}
        className="w-full max-w-sm rounded-xl bg-slate-800/80 border border-slate-700 p-8 shadow-2xl"
      >
        <div className="flex flex-col items-center mb-6">
          <img
            src="/Robot-MS-Blue.png"
            alt="MAS"
            className="w-16 h-16 mb-3"
            style={{ imageRendering: "pixelated" }}
          />
          <h1 className="text-xl font-bold text-slate-100">MAS Agent Console</h1>
          <p className="text-sm text-slate-400 mt-1">登录后开始调试会话</p>
        </div>

        <label className="block mb-4">
          <span className="text-sm text-slate-300">用户名</span>
          <input
            type="text"
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            className="mt-1 w-full rounded-lg bg-slate-900 border border-slate-600 px-3 py-2 text-slate-100 focus:border-sky-500 focus:outline-none"
            placeholder="输入用户名"
            autoFocus
          />
        </label>

        <label className="block mb-6">
          <span className="text-sm text-slate-300">密码</span>
          <input
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            className="mt-1 w-full rounded-lg bg-slate-900 border border-slate-600 px-3 py-2 text-slate-100 focus:border-sky-500 focus:outline-none"
            placeholder="输入密码"
          />
        </label>

        {error && (
          <p className="mb-4 text-sm text-red-400 bg-red-950/50 rounded-lg px-3 py-2">
            {error}
          </p>
        )}

        <button
          type="submit"
          disabled={loading || !username || !password}
          className="w-full rounded-lg bg-sky-600 hover:bg-sky-500 disabled:bg-slate-600 disabled:cursor-not-allowed px-4 py-2.5 font-medium text-white transition-colors"
        >
          {loading ? "登录中…" : "登录"}
        </button>
      </form>
    </div>
  );
}

// ── ask_user 中断卡片（自动渲染在 CopilotChat 内部） ────

/**
 * 后端 ask_user 工具挂起后，sink 发 RUN_FINISHED { outcome: interrupt }，
 * interrupt.metadata 包含原始工具参数：{ question, type, options }。
 * useInterrupt 自动捕获并在聊天流中渲染卡片。
 */
function AskUserInterrupt() {
  useInterrupt({
    render: ({ interrupt, resolve, cancel }) => {
      const meta = interrupt?.metadata as
        | { question?: string; type?: string; options?: string[] }
        | undefined;
      const question =
        meta?.question || interrupt?.message || "等待输入…";
      const type = meta?.type || "text";
      const options = meta?.options || [];

      return (
        <AskUserCard
          question={question}
          type={type}
          options={options}
          onResolve={(answer) => resolve(answer)}
          onCancel={() => cancel()}
        />
      );
    },
  });

  return null;
}

/** 提问卡片——支持单选 / 多选 / 简答三种类型 */
function AskUserCard({
  question,
  type,
  options,
  onResolve,
  onCancel,
}: {
  question: string;
  type: string;
  options: string[];
  onResolve: (answer: string | string[]) => void;
  onCancel: () => void;
}) {
  const [textValue, setTextValue] = useState("");
  const [selected, setSelected] = useState<string[]>([]);

  const handleSubmit = () => {
    if (type === "multi_select") {
      onResolve(selected);
    } else {
      // single_select: selected[0]; text: textValue
      onResolve(type === "text" ? textValue : selected[0]);
    }
  };

  const toggleOption = (opt: string) => {
    if (type === "single_select") {
      setSelected([opt]);
    } else {
      setSelected((prev) =>
        prev.includes(opt) ? prev.filter((o) => o !== opt) : [...prev, opt],
      );
    }
  };

  const canSubmit =
    type === "text" ? textValue.trim().length > 0 : selected.length > 0;

  return (
    <div className="my-3 rounded-xl border border-sky-500/40 bg-gradient-to-br from-sky-950/60 to-slate-900 p-4 shadow-lg">
      {/* 问题 */}
      <div className="mb-3 flex items-start gap-2">
        <span className="mt-0.5 text-lg">❓</span>
        <p className="flex-1 text-sm text-slate-100">{question}</p>
      </div>

      {/* 选项区 */}
      {type === "text" && (
        <textarea
          value={textValue}
          onChange={(e) => setTextValue(e.target.value)}
          className="mb-3 w-full rounded-lg border border-slate-600 bg-slate-800 px-3 py-2 text-sm text-slate-100 placeholder-slate-500 focus:border-sky-500 focus:outline-none"
          placeholder="输入你的回答…"
          rows={2}
          autoFocus
        />
      )}

      {(type === "single_select" || type === "multi_select") && (
        <div className="mb-3 flex flex-wrap gap-2">
          {options.map((opt) => {
            const active = selected.includes(opt);
            return (
              <button
                key={opt}
                onClick={() => toggleOption(opt)}
                className={`rounded-lg border px-3 py-1.5 text-sm transition-colors ${
                  active
                    ? "border-sky-400 bg-sky-500/20 text-sky-200"
                    : "border-slate-600 bg-slate-800 text-slate-300 hover:border-slate-500"
                }`}
              >
                {type === "single_select" && (
                  <span className="mr-1.5">{active ? "◉" : "○"}</span>
                )}
                {type === "multi_select" && (
                  <span className="mr-1.5">{active ? "☑" : "☐"}</span>
                )}
                {opt}
              </button>
            );
          })}
        </div>
      )}

      {/* 操作按钮 */}
      <div className="flex justify-end gap-2">
        <button
          onClick={onCancel}
          className="rounded-lg border border-slate-600 px-3 py-1.5 text-xs text-slate-400 hover:bg-slate-700"
        >
          取消
        </button>
        <button
          onClick={handleSubmit}
          disabled={!canSubmit}
          className="rounded-lg bg-sky-600 px-4 py-1.5 text-xs font-medium text-white transition-colors hover:bg-sky-500 disabled:cursor-not-allowed disabled:bg-slate-700"
        >
          提交
        </button>
      </div>
    </div>
  );
}

// ── 聊天视图（在 CopilotKit context 内） ──────────────────

function ChatView({
  conversation,
  auth,
  onNewConversation,
  onLogout,
}: {
  conversation: Conversation;
  auth: AuthState;
  onNewConversation: () => void;
  onLogout: () => void;
}) {
  return (
    <div className="flex flex-col h-screen bg-slate-900">
      {/* ask_user 中断卡片 hook（自动渲染到 CopilotChat 内部） */}
      <AskUserInterrupt />
      {/* 顶栏 */}
      <header className="flex items-center justify-between border-b border-slate-700 px-4 py-3 bg-slate-800">
        <div className="flex items-center gap-3">
          <img
            src="/Robot-MS-Blue.png"
            alt=""
            className="w-8 h-8"
            style={{ imageRendering: "pixelated" }}
          />
          <div>
            <span className="text-sm font-semibold text-slate-100">
              MAS Agent
            </span>
            <span className="ml-2 text-xs text-slate-400">
              conv #{conversation.id} · {conversation.model}
            </span>
          </div>
        </div>
        <div className="flex items-center gap-2">
          <span className="text-xs text-slate-500">{auth.user.username}</span>
          <button
            onClick={onNewConversation}
            className="rounded-md border border-slate-600 px-3 py-1 text-xs text-slate-300 hover:bg-slate-700 transition-colors"
          >
            新会话
          </button>
          <button
            onClick={onLogout}
            className="rounded-md border border-slate-600 px-3 py-1 text-xs text-slate-300 hover:bg-slate-700 transition-colors"
          >
            退出
          </button>
        </div>
      </header>

      {/* 聊天区 */}
      <div className="flex-1 overflow-hidden">
        <CopilotChat
          labels={{
            title: "MAS Agent",
            initial: "你好！我是 MAS 智能体，有什么可以帮你的？",
            placeholder: "输入消息…",
          }}
          className="h-full"
        />
      </div>
    </div>
  );
}

// ── 聊天容器（创建 conversation + 渲染 CopilotKit） ────────

function ChatShell({
  auth,
  onLogout,
}: {
  auth: AuthState;
  onLogout: () => void;
}) {
  const [conversation, setConversation] = useState<Conversation | null>(null);
  const [error, setError] = useState("");

  const createConversation = useCallback(async () => {
    setError("");
    setConversation(null);

    try {
      const res = await fetch(`${MAS_API}/conversation/create`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${auth.token}`,
        },
        body: JSON.stringify({
          title: `console-${new Date().toISOString().slice(0, 19)}`,
          model: CONVERSATION_MODEL_PLACEHOLDER,
          system_prompt: null,
        }),
      });

      if (res.status === 401) {
        onLogout();
        return;
      }

      if (!res.ok) {
        const data = await res.json().catch(() => ({}));
        throw new Error(
          data.error || data.message || `创建会话失败 (${res.status})`,
        );
      }

      const data = await res.json();
      setConversation({
        id: data.id,
        title: data.title,
        model: data.model,
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : "网络错误");
    }
  }, [auth, onLogout]);

  useEffect(() => {
    createConversation();
  }, [createConversation]);

  // 错误态
  if (error) {
    return (
      <div className="flex flex-col items-center justify-center min-h-screen bg-slate-900 gap-4">
        <p className="text-red-400">{error}</p>
        <div className="flex gap-3">
          <button
            onClick={createConversation}
            className="rounded-lg bg-sky-600 hover:bg-sky-500 px-4 py-2 text-sm text-white"
          >
            重试
          </button>
          <button
            onClick={onLogout}
            className="rounded-lg border border-slate-600 px-4 py-2 text-sm text-slate-300 hover:bg-slate-700"
          >
            退出登录
          </button>
        </div>
      </div>
    );
  }

  // 加载态
  if (!conversation) {
    return (
      <div className="flex items-center justify-center min-h-screen bg-slate-900">
        <p className="text-slate-400">正在创建会话…</p>
      </div>
    );
  }

  // 正常态：CopilotKit provider 绑定 threadId = conversation_id
  return (
    <CopilotKit
      agent="mas_agent"
      runtimeUrl="/api/copilotkit"
      threadId={String(conversation.id)}
      headers={() => ({ Authorization: `Bearer ${auth.token}` })}
    >
      <ChatView
        conversation={conversation}
        auth={auth}
        onNewConversation={createConversation}
        onLogout={onLogout}
      />
    </CopilotKit>
  );
}

// ── 根组件 ────────────────────────────────────────────────

export default function Home() {
  const [auth, setAuth] = useState<AuthState | null>(null);

  // 从 localStorage 恢复登录态
  useEffect(() => {
    const stored = localStorage.getItem(STORAGE_KEY);
    if (stored) {
      try {
        setAuth(JSON.parse(stored));
      } catch {
        localStorage.removeItem(STORAGE_KEY);
      }
    }
  }, []);

  const handleLogin = (newAuth: AuthState) => {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(newAuth));
    setAuth(newAuth);
  };

  const handleLogout = () => {
    localStorage.removeItem(STORAGE_KEY);
    setAuth(null);
  };

  if (!auth) {
    return <LoginForm onLogin={handleLogin} />;
  }

  return <ChatShell auth={auth} onLogout={handleLogout} />;
}
