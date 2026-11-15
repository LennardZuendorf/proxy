#!/usr/bin/env node
import { main } from "../dist/index.js"

// main() turns a failure into one line on stderr and exit code 1 (issue #11);
// this last-resort catch only exists so a bug inside that reporting path can
// never resurface as an unhandled-rejection banner.
main().catch((error) => {
  console.error(error instanceof Error ? error.message : error)
  process.exitCode = 1
})
