import type { UsageWindow } from "@/status"

const providerLabels: Record<string, string> = {
  claude: "Claude",
  chatgpt: "ChatGPT",
  meridian: "Meridian",
  "ollama-cloud": "Ollama Cloud",
  "opencode-go": "OpenCode Go",
  openrouter: "OpenRouter",
}

export const windowLabels: Record<UsageWindow["kind"], string> = {
  five_hour: "Five hours",
  weekly: "Weekly",
  weekly_family: "Weekly model family",
  monthly: "Monthly",
  key_limit: "Provider key limit",
  budget: "Local budget estimate",
  session: "Session",
  rolling: "Rolling",
  balance: "Balance",
  unknown: "Unknown window",
}

export function percent(remaining: number) {
  return remaining.toLocaleString(undefined, { maximumFractionDigits: 2 }) + "%"
}

export function providerLabel(provider: string) {
  return providerLabels[provider] ?? provider
}

export function targetProviderLabel(provider: string, model: string) {
  if (provider !== "meridian") return providerLabel(provider)
  if (model === "Private model") return "Provider unknown"
  return /^(openai\/)?gpt-/.test(model) ? "ChatGPT" : "Claude"
}

export function ageLabel(age: number) {
  const seconds = Math.floor(age / 1_000)
  if (seconds < 1) return "Just now"
  if (seconds < 60) return `${seconds}s ago`
  if (seconds < 3_600) return `${Math.floor(seconds / 60)}m ago`
  if (seconds < 86_400) return `${Math.floor(seconds / 3_600)}h ago`
  return `${Math.floor(seconds / 86_400)}d ago`
}

export function localTime(at: number) {
  const date = new Date(at)
  return Number.isNaN(date.valueOf())
    ? "time unknown"
    : date.toLocaleString(undefined, {
        month: "short",
        day: "numeric",
        hour: "numeric",
        minute: "2-digit",
      })
}
