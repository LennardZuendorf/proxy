const target = { provider: "chatgpt", model: "gpt-6.3-astra", effort: "medium" }
export const title = "rproxy"
const reading = { freshness: "fresh", observed_at_ms: 1800000000000 }
export const model = {
  ...reading, age_ms: 0, service: "running", last_known: false, last_failure: null,
  allowed_actions: ["stop", "restart"], pending: null, history_available: true, recent_routes: [],
  dashboard: {
    providers: [{ provider: "claude", connections: [{ ...reading,
      windows: [{ ...reading, kind: "weekly", remaining_percent: 96, resets_at_ms: null }],
    }] }],
    profiles: ["mixed", "claude-only", "chatgpt-only"].map(name => ({ name, routes: [{ tier: "genius", mode: "pinned", next: target, targets: [target] }] })),
  },
}
export const stale = { ...model, freshness: "stale", age_ms: 600000 }

export async function exerciseUpdates(page, send, assert) {
  const provider = model.dashboard.providers[0]
  const withTwoProviders = {
    ...model,
    dashboard: { ...model.dashboard, providers: [provider, { ...provider, provider: "chatgpt" }] },
  }
  await send(withTwoProviders, "5")
  const quota = page.getByRole("region", { name: "Provider quota" })
  const claude = quota.getByRole("button", { name: /^Claude/ })
  const chatgpt = quota.getByRole("button", { name: /^ChatGPT/ })
  await claude.focus()
  await page.keyboard.press("ArrowDown")
  assert.ok(await chatgpt.evaluate(el => el === document.activeElement))
  await page.keyboard.press("Space")
  assert.equal(await claude.getAttribute("aria-expanded"), "true")
  assert.equal(await chatgpt.getAttribute("aria-expanded"), "true")
  await send({ ...withTwoProviders, age_ms: 5000 }, "6")
  assert.ok(await chatgpt.evaluate(el => el === document.activeElement))
  await page.keyboard.press("Enter")
  assert.equal(await chatgpt.getAttribute("aria-expanded"), "false")
  assert.equal(await claude.getAttribute("aria-expanded"), "true")

  const history = page.getByRole("button", { name: "Recent routing" })
  await history.focus()
  await page.keyboard.press("Space")
  assert.equal(await history.getAttribute("aria-expanded"), "true")
  await page.keyboard.press("Enter")
  assert.equal(await history.getAttribute("aria-expanded"), "false")

  await page.getByRole("radio", { name: "Claude Only" }).focus()
  await page.keyboard.press("ArrowRight")
  const option = page.getByRole("radio", { name: "ChatGPT Only" })
  await send({ ...model, age_ms: 6000 }, "7")
  assert.ok(await option.isChecked())
  assert.ok(await option.evaluate(el => el === document.activeElement))
  const stop = page.getByRole("button", { name: "Stop", exact: true })
  await stop.focus()
  await send({ ...model, pending: "stop", allowed_actions: [] }, "8")
  await page.keyboard.press("Enter")
  assert.equal(await page.evaluate(() => window.calls.includes("request_action")), false)
  assert.ok(await stop.evaluate(el => el === document.activeElement))
  await send({ ...model, feedback: { kind: "error", message: "Failed to stop" } }, "9")
  assert.ok(await page.getByText("Failed to stop").isVisible())
  await send({ ...model, service: "stopped", allowed_actions: ["start"] }, "10")
  const start = page.getByRole("button", { name: "Start", exact: true })
  assert.ok(await start.isEnabled())
  await start.click()
  await start.dispatchEvent("click")
  assert.equal(await page.evaluate(() => window.calls.filter(c => c === "request_action").length), 1)
}
