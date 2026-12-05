// Shared give-up flag for the events socket, paused on by PTY retry gates.
// Separate module to avoid a store <-> PTY socket import cycle.

let givenUp = false

export function setAppSocketGivenUp(value: boolean): void {
  givenUp = value
}

export function appSocketGivenUp(): boolean {
  return givenUp
}
