import { readFile } from "node:fs/promises"
import { applyEdits, modify, type JSONPath } from "jsonc-parser"

export interface JsonEdit {
  path: JSONPath
  value: unknown
}

/**
 * Read a file's raw text, or "" if it doesn't exist yet. Shared by every
 * JSON/JSONC writer in this codebase so "create or update" is one code path.
 */
export async function readTextOrEmpty(path: string): Promise<string> {
  try {
    return await readFile(path, "utf8")
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return ""
    throw error
  }
}

/**
 * Apply targeted edits to a JSON/JSONC document via jsonc-parser's `modify`,
 * so keys, ordering, and comments outside the touched paths survive — the one
 * primitive `configureOpencode` (hook-opencode) and `writeViaHeadroomProfile`
 * (this package) both go through now, replacing two independent hand-rolled
 * read-modify-write implementations that were the root cause of an earlier
 * provider-clobbering bug and of `opencode.json` losing user comments on
 * every write (see PR #1 review).
 *
 * A `path: []` edit replaces the whole document. jsonc-parser's own root-edit
 * behavior isn't relied on for that case — there is no surrounding text left
 * to preserve when the whole document is being replaced, so it's just
 * re-serialized directly.
 */
export function updateJsonc(existingText: string | undefined, edits: JsonEdit[], emptyFallback = "{}"): string {
  let text = existingText && existingText.trim() !== "" ? existingText : emptyFallback
  for (const edit of edits) {
    if (edit.path.length === 0) {
      text = `${JSON.stringify(edit.value, null, 2)}\n`
      continue
    }
    const result = modify(text, edit.path, edit.value, {
      formattingOptions: { insertSpaces: true, tabSize: 2, eol: "\n" },
    })
    text = applyEdits(text, result)
  }
  return text
}
