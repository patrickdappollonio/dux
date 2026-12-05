/** POSIX single-quote `text`, matching `dux_core::shell_quote::single_quote`. */
export function singleQuoted(text: string): string {
  return `'${text.replaceAll("'", `'\\''`)}'`
}
