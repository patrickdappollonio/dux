// Pure search matching for the flat agent/terminal list, shared by the desktop sidebar and
// the mobile hub. A query matches case-insensitively as a substring against a small set of
// fields per row kind; an empty or whitespace query matches everything.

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
  // The agent keeps it out of sight.
  hidden: boolean
  // It lives in the agent's own repository, so a sentence names it by its number alone.
  own_repo: boolean
}

// Everything an agent row is searched by; `prs` holds hidden pull requests too, in the agent's
// order.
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

// What both surfaces say when they refuse to reorder the list because the search shows
// some agents out of their usual order: a move made there would save an order the person
// never saw. The same words as `REORDER_REFUSED_DURING_SEARCH` in dux-core's
// `agent_search.rs`; the shared fixture holds both to them.
export const REORDER_REFUSED_DURING_SEARCH =
  "Nothing was reordered, because this search lists some agents out of their usual order. " +
  "Clear the search, then reorder the list."

// Why an agent matched a search. The Rust twin is `MatchReason` in dux-core's agent_search.rs.
export type MatchReason =
  // Its name, branch or location, or the query is empty.
  | { kind: "fields" }
  // Its pull requests, by number or address: the first that matched, a shown one before a
  // hidden one, and how many more matched.
  | { kind: "pull_request"; first: SearchPullRequest; more: number }
  | { kind: "own_repository"; repository: SearchRepository }
  // Only a pull request from this repository.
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

// How an agent matches a raw query, or null when it does not. Beyond the name, branch and
// location: `#418` matches pull request numbers starting with 418 and nothing else, plain digits
// match them too, a pull request address or `owner/repo#418` matches that pull request, a
// repository address matches that repository, and other text matches part of `owner/repo`.
// The Rust twin is `match_agent` in dux-core's agent_search.rs, over the shared fixture.
export function matchAgent(fields: AgentSearchFields, query: string): AgentMatch | null {
  const reason = matchReason(fields, query)
  if (reason === null) return null
  return reason.kind === "pull_request_repository" ? "pull_request_repository" : "direct"
}

// Why an agent matches a raw query, by `matchAgent`'s rule, or null when it does not. When
// several reasons hold, the first of these wins: its name, branch or location, a pull request,
// its own repository, a pull request's repository. The Rust twin is `match_reason`.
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

// The reason naming the first of `prs` that `hit` accepts, a shown one before a hidden one, or
// null when it accepts none.
function pullRequestReason(
  prs: SearchPullRequest[],
  hit: (pr: SearchPullRequest) => boolean,
): MatchReason | null {
  const matched = prs.filter(hit)
  if (matched.length === 0) return null
  const first = matched.find((pr) => !pr.hidden) ?? matched[0]
  return { kind: "pull_request", first, more: matched.length - 1 }
}

// The extra line an agent row shows when the search found it through a pull request or a
// repository: the words, and the characters of their plain text the search lights up.
export interface MatchLine {
  prose: Prose
  highlight: { start: number; end: number }
}

// How a sentence names a pull request: `#418` in the agent's own repository, `acme/infra#77`
// from any other. The same rule as `prName` in lib/pr.ts, over the search's own fields.
const searchPrName = (pr: SearchPullRequest) =>
  pr.own_repo ? `#${pr.number}` : `${pr.owner_repo}#${pr.number}`

// The line an agent row adds under a search, or null when it needs none: it does not match, or
// it matched by name, branch or location. The highlight sits on the name the line gives: the
// part the query spells, or all of it when the query named it another way, as an address does.
// The Rust twin is `match_line` in dux-core's agent_search.rs, over the shared fixture.
export function agentMatchLine(fields: AgentSearchFields, query: string): MatchLine | null {
  const reason = matchReason(fields, query)
  if (reason === null || reason.kind === "fields") return null
  const prose =
    reason.kind === "pull_request"
      ? pullRequestMatchProse(searchPrName(reason.first), reason.first.hidden, reason.more)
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

// How an agent row matches a raw query. `location` is whatever the row's second line shows, so
// typing part of a path finds a standalone agent. Provider names are deliberately not searched,
// since "claude"/"codex" would surface almost every agent.
export function sessionSearchMatch(
  session: SessionView,
  location: string,
  query: string,
): AgentMatch | null {
  return matchAgent(sessionSearchFields(session, location), query)
}

// The line an agent row adds under a search; see `agentMatchLine`.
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

// Match a terminal row against a raw query: its label, its running foreground command, the
// owner label, and the project name.
export function matchesTerminalQuery(
  terminal: TerminalView,
  ownerLabel: string,
  projectName: string,
  query: string,
): boolean {
  const q = normalizeQuery(query)
  return haystackHas(q, terminal.label, terminal.foreground_cmd, ownerLabel, projectName)
}

// The code-point range (start inclusive, end exclusive) of the first case-insensitive
// occurrence of `query` in `field`, or null when the query is empty or does not occur. It
// applies the exact normalization the filter does, so what highlights is what matched.
// Code points, because labels carry emoji and CJK and a byte or UTF-16 index would land a
// highlight mid-character; lowercasing can expand a code point (ß to ss), so each lowered
// point records its source index and the range maps back through that.
// The TS twin of dux-core's `match_char_range`, over shared test vectors.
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

/** The location field an agent row shows, and therefore the one its search matches: the
 * project's name for a managed agent, the home-collapsed folder for a standalone one. One
 * helper for the filter and the highlight, so neither can use a field the other does not.
 * The Rust twin is `agent_search_location` in the terminal UI. */
export function agentSearchLocation(
  session: SessionView,
  projectName: (id: string) => string,
): string {
  const location = workspaceLocation(session.workspace)
  return location.kind === "project"
    ? projectName(location.projectId)
    : location.label
}
