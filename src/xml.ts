/** An element of an XML text: its name without a prefix, its attributes, and the elements inside it. */
export interface Xml {
  name: string;
  attrs: Record<string, string>;
  children: Xml[];
}

const ENTITY: Record<string, string> = { lt: "<", gt: ">", amp: "&", quot: '"', apos: "'" };
const ATTR = /([^\s=]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;

function plain(value: string): string {
  if (!value.includes("&")) return value;
  return value.replace(/&(#x[0-9a-f]+|#\d+|\w+);/gi, (all, e: string) => {
    if (e[0] !== "#") return ENTITY[e] ?? all;
    const code = e[1].toLowerCase() === "x" ? parseInt(e.slice(2), 16) : Number(e.slice(1));
    return code <= 0x10ffff ? String.fromCodePoint(code) : all;
  });
}

/** The elements of an XML text, in one pass. It keeps elements and attributes
 *  and skips the text between them, which is all a plan from SQL Server needs.
 *  Throws on a text that ends early or closes what it didn't open. */
export function readXml(text: string): Xml[] {
  const top: Xml[] = [];
  const open: Xml[] = [];
  const after = (what: string, from: number) => {
    const at = text.indexOf(what, from);
    if (at < 0) throw new Error("It ends in the middle.");
    return at + what.length;
  };
  for (let at = text.indexOf("<"); at >= 0; at = text.indexOf("<", at)) {
    if (text.startsWith("<!--", at)) at = after("-->", at);
    else if (text.startsWith("<![CDATA[", at)) at = after("]]>", at);
    else {
      // The tag ends at the first > outside quotes.
      let end = at + 1;
      for (let quote = 0; ; end++) {
        const c = text.charCodeAt(end);
        if (Number.isNaN(c)) throw new Error("It ends in the middle.");
        if (quote) quote = c === quote ? 0 : quote;
        else if (c === 34 || c === 39) quote = c;
        else if (c === 62) break;
      }
      const tag = text.slice(at + 1, end);
      at = end + 1;
      if (tag[0] === "?" || tag[0] === "!") continue;
      const word = /^\/?\s*([^\s/]+)/.exec(tag)?.[1] ?? "";
      const name = word.slice(word.indexOf(":") + 1);
      if (tag[0] === "/") {
        if (open.pop()?.name !== name) throw new Error(`</${name}> closes what isn’t open.`);
        continue;
      }
      const el: Xml = { name, attrs: {}, children: [] };
      for (const [, key, double, single] of tag.slice(word.length).matchAll(ATTR)) {
        if (!key.startsWith("xmlns")) el.attrs[key] = plain(double ?? single);
      }
      (open.at(-1)?.children ?? top).push(el);
      if (!tag.endsWith("/")) open.push(el);
    }
  }
  if (open.length) throw new Error("It ends in the middle.");
  return top;
}
