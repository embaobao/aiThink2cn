/**
 * Bilingual-Sidecar · dsh(DeepSeek Harness)插件 — Node 半
 *
 * 只做一件事:把翻译网关地址带进浏览器。浏览器半(client.js)在页面里跑,没有环境变量;
 * 这里在 dsh 进程里跑,读得到 BSC_GATEWAY_URL,经 dsh 官方的 index 注入表发成一个页面全局
 * (与 dsh 自己发布 __DSH_CONNECTION_RECOVERY__ 同一机制;dsh 会转义 "<",字符串逃不出 script 元素)。
 *
 * 没有 webServer 的 profile(headless / acp)不会触发这个事件,浏览器半退回默认地址 http://127.0.0.1:18080。
 */
const DEFAULT_GATEWAY = "http://127.0.0.1:18080";

/** 兼容旧名 BSC_TRANSLATE_URL(形如 http://host:port/translate):去掉 /translate 就是网关根。 */
export function resolveGateway(env = process.env) {
  const raw = env.BSC_GATEWAY_URL || (env.BSC_TRANSLATE_URL || "").replace(/\/translate\/?$/, "") || DEFAULT_GATEWAY;
  return raw.replace(/\/$/, "");
}

export function apply(ctx) {
  const gateway = resolveGateway();
  ctx.inject(["webServer"], (webCtx) => {
    webCtx.on("webserver/index-inject", (table) => {
      table.push({ kind: "global", name: "__DSH_BSC_GATEWAY__", value: gateway });
    });
  });
}
