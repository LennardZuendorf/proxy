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
 * the config writer (`makeActive`, used by `mergeProfileFirst`), the advisory
 * reader (`isActive`, used by `proxy down`) and the HTTP-response reader
 * (`parseActiveFromListPayload`, used by `checkMeridianProfileActive`) are
 * provably using the same rule. Before this module existed, the writer and
 * reader each hand-rolled the assumption separately, with nothing to catch
 * them drifting apart (see PR #1 review).
 *
 * The rule: an explicit marker wins. A profile flagged `isActive: true` (or
 * `active: true`) is the active one even when it is not first, because that is
 * what Meridian reports in its own `/profiles/list` payload. With no marker at
 * all — the shape older Meridian builds write, and the only shape `proxy up`
 * used to produce — the fallback is *list order*: the first entry wins.
 * An all-`false` list counts as "no selection" and also falls back to order,
 * so a file can never resolve to "nothing is active".
 */
export function resolveActiveId(entries: ProfileEntry[]): string | undefined {
  const flagged = entries.find((entry) => entry.isActive === true || entry.active === true)
  return (flagged ?? entries[0])?.id
}

/** True when `id` is the profile `resolveActiveId` picks for `entries`. */
export function isActive(entries: ProfileEntry[], id: string): boolean {
  return resolveActiveId(entries) === id
}

/**
 * Make `id` the active profile, in both signals Meridian might read.
 *
 * The entry with `id` is moved to the front (list order, the fallback rule)
 * **and** marked `isActive: true`, while every other entry loses its
 * `isActive` / `active` flag. Writing both is deliberate: `proxy up` must be
 * correct whether Meridian honours the flag or only list order, and a foreign
 * `isActive: true` left in place would otherwise contradict the hoist — the
 * exact silent-bypass state this module exists to prevent.
 *
 * No-op (same array) when the id is absent; otherwise a new array is returned
 * even if the entry is already first, because its flags may still be wrong.
 */
export function makeActive<T extends ProfileEntry>(profiles: T[], id: string): T[] {
  const index = profiles.findIndex((profile) => profile.id === id)
  if (index < 0) return profiles

  const ordered = index === 0 ? [...profiles] : [profiles[index], ...profiles.filter((_, i) => i !== index)]

  return ordered.map((entry, position) => {
    const withoutFlags = { ...entry }
    delete withoutFlags.isActive
    delete withoutFlags.active
    return position === 0 ? { ...withoutFlags, isActive: true } : withoutFlags
  })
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
 * With neither present, this falls back to the same rule `resolveActiveId`
 * applies to profiles.json — never to a looser "found somewhere in the raw
 * body" guess, which could report a merely-listed-but-inactive profile as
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

  const activeId = resolveActiveId(entries)
  return { present, active: activeId === expectedProfileId, activeId }
}
