import assert from "node:assert/strict"
import test from "node:test"

import { acceptPanelUpdate, servicePresentation } from "../ui/src/panel-state.ts"

const running = {
  service: "running",
  freshness: "fresh",
  age_ms: 0,
  observed_at_ms: 1800000000000,
  last_known: false,
}

test("only a fresh running observation gets the success marker", () => {
  assert.deepEqual(servicePresentation(running), { label: "Running", tone: "success" })
  assert.deepEqual(servicePresentation({ ...running, freshness: "stale" }), { label: "Stale", tone: "warning" })
  assert.deepEqual(servicePresentation({ ...running, freshness: "unknown" }), { label: "Unknown", tone: "neutral" })
  assert.deepEqual(servicePresentation({ ...running, service: "unavailable", last_known: true }), { label: "Unavailable", tone: "warning" })
  assert.deepEqual(servicePresentation({ ...running, service: "recovering" }), { label: "Recovering", tone: "warning" })
  assert.deepEqual(servicePresentation({ ...running, service: "stopped" }), { label: "Stopped", tone: "neutral" })
})

test("panel opens and refreshes once per revision even beyond JavaScript safe integers", () => {
  assert.equal(acceptPanelUpdate({ type: "opened", revision: "9007199254740993" }, "9007199254740992"), true)
  assert.equal(acceptPanelUpdate({ type: "status", revision: "9007199254740992" }, "9007199254740993"), false)
  assert.equal(acceptPanelUpdate({ type: "opened", revision: "10" }, "10"), false)
  assert.equal(acceptPanelUpdate({ type: "status", revision: "10" }, "9"), true)
  assert.equal(acceptPanelUpdate({ type: "status", revision: "01" }, null), false)
  assert.equal(acceptPanelUpdate({ type: "status", revision: 1 }, null), false)
  assert.equal(acceptPanelUpdate({ type: "close", revision: "2" }, null), false)
})
