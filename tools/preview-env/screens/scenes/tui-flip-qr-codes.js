// The start-web-server status screen where `tailscale serve` points at dux: the
// header and log show the same URLs and two QR codes, tall enough to fit without scrolling.
module.exports = async ({ palette, sleep, waitFor }) => {
  await palette("start-web-server")
  await waitFor("dux server running", 30000)
  // The flip reads the machine's name off its own thread once it is serving,
  // so the codes arrive a moment after the screen does.
  await waitFor("https://demo-box.example-tailnet.ts.net", 30000)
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
  serve: JSON.stringify({
    TCP: { 443: { HTTPS: true } },
    Web: {
      "demo-box.example-tailnet.ts.net:443": {
        Handlers: { "/": { Proxy: "http://127.0.0.1:3890" } },
      },
    },
  }),
}

// The flip serves on the configured port; no journey keypress changes it.
module.exports.config = (text) => text.replace(/^port = \d+$/m, "port = 3890")

module.exports.expectText = [
  "dux server running",
  "http://100.101.102.103:3890",
  "https://demo-box.example-tailnet.ts.net",
]

module.exports.file = "tui-flip-qr-codes.png"
module.exports.cols = 160
module.exports.rows = 56
module.exports.theme = "dux_dark"
