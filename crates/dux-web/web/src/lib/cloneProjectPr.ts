import type { PullRequestCloneOffer, ReviewCopyOutlook } from "./sessionsApi"

// What the clone dialog knows when it is offering a pull request's repository
// rather than a plain clone.
export interface CloneProjectPr {
  // The text typed into the reference field, kept so choosing an existing
  // project (or a question found after the clone) can put it back.
  reference: string
  // `host/owner/repo`, or `owner/repo` when the reference named no host.
  repository: string
  // The clause naming projects dux could not check, when some were skipped.
  incompleteSummary: string | null
  hasProjects: boolean
  offer: PullRequestCloneOffer
  // What the folder holds as the dialog last saw it: a clone, or an add.
  folder: "free" | "checkout"
  // Review-copy outlook for the PR's head branch in the current folder (from
  // the initial offer or the latest folder check).
  reviewCopy: ReviewCopyOutlook
  // The answer for a name typed in the form of a review copy of the branch,
  // which is the server's to give: only that name's.
  typed: { name: string; outlook: ReviewCopyOutlook } | null
  reviewCopyAgreed: boolean
}

const NOT_NEEDED: ReviewCopyOutlook = { state: "not_needed" }

// Uses the offer or typed-name outlook; any other name is checked by the server on submit.
export function reviewCopyShown(pr: CloneProjectPr, name: string): ReviewCopyOutlook {
  const trimmed = name.trim()
  if (trimmed === pr.offer.head_branch) return pr.reviewCopy
  return pr.typed?.name === trimmed ? pr.typed.outlook : NOT_NEEDED
}

// Only decides whether to ask the server; the server determines if a review copy is needed.
export function looksLikeReviewCopy(pr: CloneProjectPr, name: string): boolean {
  const trimmed = name.trim()
  if (!trimmed.startsWith(pr.offer.head_branch)) return false
  return /^-review(-\d+)?$/.test(trimmed.slice(pr.offer.head_branch.length))
}

export function reviewCopyBlocksSubmit(pr: CloneProjectPr, name: string): boolean {
  const shown = reviewCopyShown(pr, name)
  return (
    shown.state === "no_free_name" ||
    (shown.state === "needed" && !pr.reviewCopyAgreed)
  )
}

export function reviewCopyAgreement(
  pr: CloneProjectPr,
  name: string,
): { review_copy: true; review_copy_reason: string; review_copy_branch: string } | null {
  const shown = reviewCopyShown(pr, name)
  if (shown.state !== "needed" || !pr.reviewCopyAgreed) return null
  return {
    review_copy: true,
    review_copy_reason: shown.reason,
    review_copy_branch: shown.copy_branch,
  }
}

// Returns updated state when a folder check changes the offer or review-copy
// outlook (resetting agreement so the user confirms again), or null if unchanged.
export function foldFolderAnswer(
  pr: CloneProjectPr,
  answer: { state: "free" | "checkout"; review_copy?: ReviewCopyOutlook },
  name: string,
): CloneProjectPr | null {
  const trimmed = name.trim()
  if (trimmed !== "" && trimmed !== pr.offer.head_branch) {
    const outlook: ReviewCopyOutlook = answer.review_copy ?? NOT_NEEDED
    const shown = pr.typed?.name === trimmed ? pr.typed.outlook : NOT_NEEDED
    if (answer.state === pr.folder && JSON.stringify(outlook) === JSON.stringify(shown)) {
      return null
    }
    return {
      ...pr,
      folder: answer.state,
      // The branch's own answer is no longer known for a different folder.
      reviewCopy:
        answer.state === pr.folder
          ? pr.reviewCopy
          : answer.state === "checkout"
            ? { state: "unknown" }
            : pr.offer.review_copy,
      typed: { name: trimmed, outlook },
      reviewCopyAgreed: false,
    }
  }
  const reviewCopy: ReviewCopyOutlook =
    answer.state === "checkout"
      ? (answer.review_copy ?? { state: "unknown" })
      : pr.offer.review_copy
  if (
    answer.state === pr.folder &&
    JSON.stringify(reviewCopy) === JSON.stringify(pr.reviewCopy)
  ) {
    return null
  }
  return { ...pr, folder: answer.state, reviewCopy, reviewCopyAgreed: false }
}
