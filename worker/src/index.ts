// rune.recipes
//
// The site is static files (site/dist), served by the assets binding. This Worker only answers
// /release/*, the update feed and downloads, straight from the RELEASES bucket. release/ writes
// the bucket; nothing here writes.
//
//   /release/<app>/<artifact>/<channel>.json        the manifest apps poll (no-cache, ETag)
//   /release/<app>/index.json                       every artifact and channel of an app
//   /release/<app>/files/<sha256>/<filename>        an immutable file (Range supported)
//   /release/<app>/history/<artifact>/<channel>/<n>.json
//   /release/<app>/<artifact>/<channel>/<target>    302 to the channel's current file, for people
//   /release/<app>/<artifact>/<channel>/<target>/info   that file's version, url, size and sha256
//
// A bucket key is the path after /release/.

interface Env {
  ASSETS: Fetcher
  RELEASES: R2Bucket
}

const NAME = /^[a-z][a-z0-9-]{0,31}$/
const TARGET = /^[a-z0-9]+(-[a-z0-9_]+){0,3}$/
const RESERVED = new Set(["files", "history", "index"])

interface Manifest {
  app: string
  artifact: string
  channel: string
  sequence: number
  published_at: string
  release: {
    version: string
    notes_url?: string
    targets: Record<string, { url: string; size: number; sha256: string }>
  }
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url)
    if (url.hostname === "www.rune.recipes") {
      url.hostname = "rune.recipes"
      return Response.redirect(url.toString(), 301)
    }
    if (url.pathname !== "/release" && !url.pathname.startsWith("/release/")) return env.ASSETS.fetch(request)
    if (request.method !== "GET" && request.method !== "HEAD") return problem(405, "Only GET and HEAD.", { allow: "GET, HEAD" })

    let key: string
    try {
      key = decodeURIComponent(url.pathname.slice("/release/".length))
    } catch {
      return problem(400, "The path is not valid.")
    }
    const parts = key.split("/")
    if (!key || parts.some((part) => part === "" || part === "." || part === "..")) return problem(404, "Nothing here.")

    const latest = latestLink(parts)
    if (latest) return current(env, latest)
    return object(request, env, key)
  },
} satisfies ExportedHandler<Env>

/** <app>/<artifact>/<channel>/<target>[/info], when the path is one. */
function latestLink(parts: string[]) {
  if (parts.length !== 4 && !(parts.length === 5 && parts[4] === "info")) return null
  const [app, artifact, channel, target] = parts as [string, string, string, string]
  if (!NAME.test(app) || !NAME.test(artifact) || !NAME.test(channel) || !TARGET.test(target)) return null
  if (RESERVED.has(artifact)) return null
  return { app, artifact, channel, target, info: parts.length === 5 }
}

async function current(env: Env, link: { app: string; artifact: string; channel: string; target: string; info: boolean }) {
  const found = await env.RELEASES.get(`${link.app}/${link.artifact}/${link.channel}.json`)
  if (!found) return problem(404, `No ${link.channel} channel of ${link.app} ${link.artifact}.`)
  let manifest: Manifest
  try {
    manifest = await found.json<Manifest>()
  } catch {
    return problem(502, "The channel's manifest is not valid JSON.")
  }
  const file = manifest.release?.targets?.[link.target]
  if (!file) {
    const targets = Object.keys(manifest.release?.targets ?? {})
    return problem(404, `No ${link.target} file in this release. It has: ${targets.join(", ") || "none"}.`)
  }
  const headers = { "cache-control": "public, max-age=60" }
  if (!link.info) return new Response(null, { status: 302, headers: { ...headers, location: file.url } })
  return Response.json(
    {
      app: manifest.app,
      artifact: manifest.artifact,
      channel: manifest.channel,
      target: link.target,
      version: manifest.release.version,
      sequence: manifest.sequence,
      published_at: manifest.published_at,
      ...(manifest.release.notes_url ? { notes_url: manifest.release.notes_url } : {}),
      url: file.url,
      filename: file.url.split("/").pop(),
      size: file.size,
      sha256: file.sha256,
    },
    { headers },
  )
}

async function object(request: Request, env: Env, key: string) {
  const immutable = /^[^/]+\/(files|history)\//.test(key)
  let found: R2ObjectBody | R2Object | null
  try {
    found = await env.RELEASES.get(key, { onlyIf: request.headers, range: request.headers })
  } catch {
    return problem(416, "That range can't be served.")
  }
  if (!found) return problem(404, "Nothing here.")

  const headers = new Headers()
  found.writeHttpMetadata(headers)
  headers.set("etag", found.httpEtag)
  headers.set("accept-ranges", "bytes")
  headers.set("cache-control", immutable ? "public, max-age=31536000, immutable" : "no-cache")
  if (!headers.has("content-type")) headers.set("content-type", key.endsWith(".json") ? "application/json" : "application/octet-stream")
  headers.set("x-content-type-options", "nosniff")

  // A conditional request that didn't match comes back without a body.
  if (!("body" in found)) return new Response(null, { status: 304, headers })

  let status = 200
  if (found.range && request.headers.has("range")) {
    const range = found.range as { offset?: number; length?: number; suffix?: number }
    const offset = range.suffix !== undefined ? found.size - range.suffix : (range.offset ?? 0)
    const length = range.suffix ?? range.length ?? found.size - offset
    headers.set("content-range", `bytes ${offset}-${offset + length - 1}/${found.size}`)
    headers.set("content-length", String(length))
    status = 206
  } else {
    headers.set("content-length", String(found.size))
  }
  return new Response(request.method === "HEAD" ? null : found.body, { status, headers })
}

function problem(status: number, error: string, headers: Record<string, string> = {}) {
  return Response.json({ error }, { status, headers: { "cache-control": "no-store", ...headers } })
}