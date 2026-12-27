import { encode } from "uqr";

/** What the Android app reads: the server and a key for it. `Pairing.kt` parses the same form. */
export const pairingCode = (url: string, apiKey: string) => `aqt-health:${url}#${apiKey}`;

/** A QR code of half blocks. It sets its own black and white, because a phone may not read an inverted one. */
export function qrCode(text: string): string {
  const { data, size } = encode(text, { ecc: "L", border: 2 });
  const isDark = (row: number, column: number) => data[row]?.[column] ?? false;
  const lines: string[] = [];
  for (let row = 0; row < size; row += 2) {
    let line = "";
    for (let column = 0; column < size; column++) {
      const [top, bottom] = [isDark(row, column), isDark(row + 1, column)];
      line += top ? (bottom ? "█" : "▀") : bottom ? "▄" : " ";
    }
    lines.push(`\x1b[38;5;16;48;5;231m${line}\x1b[0m`);
  }
  return lines.join("\n");
}
