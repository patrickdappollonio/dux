// The banner a signed-in browser gets when its password is weaker than today's
// minimums: the scene stores one with the minimums lowered, restores them, signs in.
const { clearToasts, expectBanner, goto } = require("../lib.js")
const { WEAK_PASSWORD, bannerClip, requireWeakPassword, resetAuth, signIn } = require("../auth.js")

module.exports = {
  file: "weak-password-banner.png",
  viewport: "desktop",
  async shoot(page, { after }) {
    after(resetAuth)
    await requireWeakPassword()
    await goto(page, "")
    await signIn(page, WEAK_PASSWORD)
    await clearToasts(page)
    await expectBanner(page, "The dux password is weaker than the minimum it asks for.")
    return bannerClip(page, "weak-password-banner")
  },
}
