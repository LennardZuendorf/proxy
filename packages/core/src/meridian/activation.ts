export interface ProfileEntry {
  id?: string
  isActive?: boolean
  active?: boolean
}

export interface MeridianActiveResolution {
  present: boolean
  active: boolean
  activeId?: string
}

/**
 * Meridian's own "which profile is active" model, factored into one place so
 * the config writer (`makeActive`, used by `mergeProfileFirst`) and the
 * HTTP-response reader (`parseActiveFromListPayload`, used by
 * `checkMeridianProfileActive`) are provably using the same rule for the
 * shape that carries no explicit marker: with none, Meridian falls back to
 * *list order* — the first entry wins. Before this module existed, the writer
 * and reader each hand-rolled that same assumption separately, with nothing
 * to catch them drifting apart (see PR #1 review).
 */
export function isActive(entries: ProfileEntry[], id: string): boolean {
  return entries[0]?.id === id
}

/** Reorders `profiles` so the entry with `id` is first. No-op if absent or already first. */
export function makeActive<T extends { id?: string }>(profiles: T[], id: string): T[] {
  const index = profiles.findIndex((p) => p.id === id)
  if (index <= 0) return profiles
  const target = profiles[index]
  const rest = profiles.filter((_, i) => i !== index)
  return [target, ...rest]
}

function entriesOf(value: unknown): ProfileEntry[] {
  return Array.isArray(value) ? (value.filter((e) => e !== null && typeof e === "object") as ProfileEntry[]) : []
}

/**
 * Work out, from Meridian's /profiles/list payload, whether `expectedProfileId`
 * is not merely *listed* but actually *active*. Two explicit signals exist:
 *
 *  - a top-level `activeProfile` field on an object-shaped response, or
 *  - a per-profile `isActive` / `active` boolean on an array-shaped one.
 *
 * With neither present, this falls back to the same list-order rule `isActive`
 * above encodes for the writer — never to a looser "found somewhere in the
 * raw body" guess, which could report a merely-listed-but-inactive profile as
 * active and hide exactly the misrouting doctor exists to catch.
 */
export function parseActiveFromListPayload(payload: unknown, expectedProfileId: string): MeridianActiveResolution {
  let entries: ProfileEntry[] = []
  let declaredActiveId: string | undefined

  if (Array.isArray(payload)) {
    entries = entriesOf(payload)
  } else if (payload !== null && typeof payload === "object") {
    const obj = payload as { activeProfile?: unknown; profiles?: unknown }
    entries = entriesOf(obj.profiles)
    const declared = obj.activeProfile
    if (typeof declared === "string") declaredActiveId = declared
    else if (declared !== null && typeof declared === "object" && typeof (declared as ProfileEntry).id === "string") {
      declaredActiveId = (declared as ProfileEntry).id
    }
  }

  const present = declaredActiveId === expectedProfileId || entries.some((e) => e.id === expectedProfileId)

  if (declaredActiveId !== undefined) {
    return { present, active: declaredActiveId === expectedProfileId, activeId: declaredActiveId }
  }

  const explicitlyActive = entries.find((e) => e.isActive === true || e.active === true)
  if (explicitlyActive) {
    return { present, active: explicitlyActive.id === expectedProfileId, activeId: explicitlyActive.id }
  }

  return { present, active: isActive(entries, expectedProfileId), activeId: entries[0]?.id }
}
