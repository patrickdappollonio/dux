// The start-web-server log with no password set, carrying the red warning
// `dux server` prints when it binds beyond this machine; the Tailscale CLI is a fake.
module.exports = async ({ palette, sendKeys, sleep, waitFor }) => {
  await palette("start-web-server")
  await waitFor("dux server running", 30000)
  // The log follows its latest line and the QR codes push the warning off the
  // top, so Home returns to the oldest line, where the warning sits.
  await sleep(3000)
  sendKeys("Home")
  await waitFor("No password is set", 30000)
  await sleep(800)
}

module.exports.tailscale = {
  ip: "100.101.102.103",
  status: JSON.stringify({
    BackendState: "Running",
    TailscaleIPs: ["100.101.102.103"],
    Self: {
      HostName: "demo-box",
      DNSName: "demo-box.example-tailnet.ts.net.",
      TailscaleIPs: ["100.101.102.103"],
      Online: true,
    },
    MagicDNSSuffix: "example-tailnet.ts.net",
    CurrentTailnet: {
      Name: "example-tailnet",
      MagicDNSSuffix: "example-tailnet.ts.net",
      MagicDNSEnabled: true,
    },
    CertDomains: ["demo-box.example-tailnet.ts.net"],
  }),
  serve: JSON.stringify({}),
}

// The flip serves on the configured port; no journey keypress changes it.
module.exports.config = (text) => text.replace(/^port = \d+$/m, "port = 3890")

module.exports.expectText = [
  "dux server running",
  "No password is set and dux is reachable beyond this machine",
]

module.exports.file = "tui-flip-no-password-warning.png"
module.exports.cols = 160
module.exports.rows = 56
module.exports.theme = "dux_dark"
