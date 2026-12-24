// Agent and terminal list search matching; agent matching and highlight ranges mirror
// crates/dux-core/src/agent_search.rs (pinned by agent_search_cross_language.json).

import type { PrView, SessionView, TerminalView } from "@/lib/types"
import { workspaceBranchName, workspaceLocation } from "@/lib/agentWorkspace"
import {
  ownRepositoryMatchProse,
  type Prose,
  proseText,
  pullRequestMatchProse,
  pullRequestRepositoryMatchProse,
} from "@/lib/prose"
import { loweredWithSource } from "@/lib/searchMatch"

export function normalizeQuery(query: string): string {
  return query.trim().toLowerCase()
}

export function haystackHas(query: string, ...fields: (string | null | undefined)[]): boolean {
  if (query === "") return true
  return fields.some((field) => (field ?? "").toLowerCase().includes(query))
}

export interface SearchRepository {
  host: string
  owner_repo: string
}

export interface SearchPullRequest extends SearchRepository {
  number: number
  hidden: boolean
  own_repo: boolean
}

// `prs` includes hidden pull requests in the agent's order.
export interface AgentSearchFields {
  title: string | null
  branch: string | null
  location: string | null
  own_repo: SearchRepository | null
  prs: SearchPullRequest[]
}

// "direct" sorts before "pull_request_repository": an agent found only because one of its
// pull requests is from a matching repository.
export type AgentMatch = "direct" | "pull_request_repository"

export const AGENT_MATCH_RANK: Record<AgentMatch, number> = {
  direct: 0,
  pull_request_repository: 1,
}

// Mirrors dux_core::agent_search::REORDER_REFUSED_DURING_SEARCH (pinned by shared fixture).
export const REORDER_REFUSED_DURING_SEARCH =
  "Nothing was reordered, because this search lists some agents out of their usual order. " +
  "Clear the search, then reorder the list."

// Why an agent matched a search. The Rust twin is `MatchReason` in dux-core's agent_search.rs.
export type MatchReason =
  // Its name, branch or location, or the query is empty.
  | { kind: "fields" }
  // First matching PR (shown before hidden) plus count of additional matches.
  | { kind: "pull_request"; first: SearchPullRequest; more: number }
  | { kind: "own_repository"; repository: SearchRepository }
  | { kind: "pull_request_repository"; repository: SearchRepository }

const isDigits = (text: string) => /^[0-9]+$/.test(text)

const stripDotGit = (name: string) => (name.endsWith(".git") ? name.slice(0, -4) : name)

interface WantedRepository {
  host: string | null
  owner_repo: string
}

type Address =
  | { kind: "pull_request"; repository: WantedRepository; number: string }
  | { kind: "repository"; repository: WantedRepository }

function names(wanted: WantedRepository, repository: SearchRepository): boolean {
  return (
    wanted.owner_repo.toLowerCase() === stripDotGit(repository.owner_repo).toLowerCase() &&
    (wanted.host === null || wanted.host === repository.host.toLowerCase())
  )
}

// A pasted address or `owner/repo#N`, or null for plain text. The Rust twin is
// `parse_address` in dux-core's agent_search.rs.
function parseAddress(trimmed: string): Address | null {
  if (/\s/.test(trimmed)) return null
  const short = /^([^/#]+)\/([^/#]+)#([0-9]+)$/.exec(trimmed)
  if (short) {
    return {
      kind: "pull_request",
      repository: { host: null, owner_repo: stripDotGit(`${short[1]}/${short[2]}`) },
      number: short[3],
    }
  }
  const scheme = ["https://", "http://"].find(
    (candidate) => trimmed.slice(0, candidate.length).toLowerCase() === candidate,
  )
  const rest = trimmed.slice(scheme?.length ?? 0)
  const path = rest.split(/[?#]/)[0]
  const segments = path.split("/").filter((segment) => segment !== "")
  if (segments.length < 3) return null
  const [host, owner, name, ...tail] = segments
  if (scheme === undefined && !host.includes(".")) return null
  const repository = {
    host: host.toLowerCase(),
    owner_repo: `${owner}/${stripDotGit(name)}`,
  }
  if (tail[0] === "pull" && tail[1] !== undefined && isDigits(tail[1])) {
    return { kind: "pull_request", repository, number: tail[1] }
  }
  return { kind: "repository", repository }
}

/** Matches a raw query against an agent's fields, PRs, and repositories;
 *  mirrors `dux_core::agent_search::match_agent`. */
export function matchAgent(fields: AgentSearchFields, query: string): AgentMatch | null {
  const reason = matchReason(fields, query)
  if (reason === null) return null
  return reason.kind === "pull_request_repository" ? "pull_request_repository" : "direct"
}

/** Returns the highest-priority match reason for `query` (mirrors `match_reason`). */
export function matchReason(fields: AgentSearchFields, query: string): MatchReason | null {
  const trimmed = query.trim()
  if (trimmed === "") return { kind: "fields" }
  if (trimmed.startsWith("#") && isDigits(trimmed.slice(1))) {
    const digits = trimmed.slice(1)
    return pullRequestReason(fields.prs, (pr) => String(pr.number).startsWith(digits))
  }
  const lowered = normalizeQuery(trimmed)
  if (haystackHas(lowered, fields.title, fields.branch, fields.location)) return { kind: "fields" }
  const address = parseAddress(trimmed)
  const byPullRequest = pullRequestReason(
    fields.prs,
    (pr) =>
      (isDigits(trimmed) && String(pr.number).startsWith(trimmed)) ||
      (address?.kind === "pull_request" &&
        String(pr.number) === address.number &&
        names(address.repository, pr)),
  )
  if (byPullRequest !== null) return byPullRequest
  const repositoryHit = (repository: SearchRepository) =>
    repository.owner_repo.toLowerCase().includes(lowered) ||
    (address?.kind === "repository" && names(address.repository, repository))
  const own = fields.own_repo
  if (own !== null && repositoryHit(own)) return { kind: "own_repository", repository: own }
  const through = fields.prs.find(repositoryHit)
  return through === undefined
    ? null
    : { kind: "pull_request_repository", repository: through }
}

function pullRequestReason(
  prs: SearchPullRequest[],
  hit: (pr: SearchPullRequest) => boolean,
): MatchReason | null {
  const matched = prs.filter(hit)
  if (matched.length === 0) return null
  const first = matched.find((pr) => !pr.hidden) ?? matched[0]
  return { kind: "pull_request", first, more: matched.length - 1 }
}

export interface MatchLine {
  prose: Prose
  highlight: { start: number; end: number }
}

/** Secondary match line for PR/repository hits (null for field hits or misses);
 *  highlights the matched span on the first chip, or the whole chip for URL matches. */
export function agentMatchLine(fields: AgentSearchFields, query: string): MatchLine | null {
  const reason = matchReason(fields, query)
  if (reason === null || reason.kind === "fields") return null
  const prose =
    reason.kind === "pull_request"
      ? pullRequestMatchProse(
          reason.first.number,
          reason.first.own_repo ? null : reason.first.owner_repo,
          reason.first.hidden,
          reason.more,
        )
      : reason.kind === "own_repository"
        ? ownRepositoryMatchProse(reason.repository.owner_repo)
        : pullRequestRepositoryMatchProse(reason.repository.owner_repo)
  const lead = prose.findIndex((segment) => typeof segment !== "string")
  const name = prose[lead] as { name: string }
  const start = Array.from(proseText(prose.slice(0, lead))).length
  const within = matchCharRange(name.name, query) ?? {
    start: 0,
    end: Array.from(name.name).length,
  }
  return { prose, highlight: { start: start + within.start, end: start + within.end } }
}

const searchPullRequest = (pr: PrView, hidden: boolean): SearchPullRequest => ({
  host: pr.host ?? "",
  owner_repo: pr.owner_repo ?? "",
  number: pr.number,
  hidden,
  own_repo: pr.own_repo !== false,
})

/** Matches a session row; pass the row's second-line `location` (project name or
 *  standalone folder). Provider names are deliberately excluded from search. */
export function sessionSearchMatch(
  session: SessionView,
  location: string,
  query: string,
): AgentMatch | null {
  return matchAgent(sessionSearchFields(session, location), query)
}

export function sessionMatchLine(
  session: SessionView,
  location: string,
  query: string,
): MatchLine | null {
  return agentMatchLine(sessionSearchFields(session, location), query)
}

function sessionSearchFields(session: SessionView, location: string): AgentSearchFields {
  return {
    title: session.title,
    branch: workspaceBranchName(session.workspace),
    location,
    own_repo: session.own_repository ?? null,
    prs: [
      ...(session.prs ?? []).map((pr) => searchPullRequest(pr, false)),
      ...(session.prs_hidden ?? []).map((pr) => searchPullRequest(pr, true)),
    ],
  }
}

export function matchesSessionQuery(
  session: SessionView,
  location: string,
  query: string,
): boolean {
  return sessionSearchMatch(session, location, query) !== null
}

export function matchesTerminalQuery(
  terminal: Pick<TerminalView, "label" | "foreground_cmd">,
  ownerLabel: string,
  projectName: string,
  query: string,
): boolean {
  const q = normalizeQuery(query)
  return haystackHas(q, terminal.label, terminal.foreground_cmd, ownerLabel, projectName)
}

/** Code-point `[start, end)` range of the first case-insensitive hit of `query` in `field`,
 *  mapping multi-char case expansions (e.g. `ß` → `ss`) back to source indices; mirrors `match_char_range`. */
export function matchCharRange(
  field: string,
  query: string,
): { start: number; end: number } | null {
  const q = Array.from(normalizeQuery(query))
  if (q.length === 0) return null
  const { lowered, sourceIndex } = loweredWithSource(field)
  if (q.length > lowered.length) return null
  for (let start = 0; start <= lowered.length - q.length; start++) {
    let hit = true
    for (let i = 0; i < q.length; i++) {
      if (lowered[start + i] !== q[i]) {
        hit = false
        break
      }
    }
    if (hit) {
      return {
        start: sourceIndex[start],
        end: sourceIndex[start + q.length - 1] + 1,
      }
    }
  }
  return null
}

/** Returns the row's displayed location (project name or standalone folder) so
 *  filtering and highlighting use the same string; mirrors TUI `agent_search_location`. */
export function agentSearchLocation(
  session: SessionView,
  projectName: (id: string) => string,
): string {
  const location = workspaceLocation(session.workspace)
  return location.kind === "project"
    ? projectName(location.projectId)
    : location.label
}
