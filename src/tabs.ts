// The tabs of the Query screen: the query itself, and one for each table that
// was opened. Looking at a table never touches what's written in the editor.
import type { Table } from "./sqlApi";

/** A table's rows. */
export interface DataTab {
  /** A new one for every table shown, so nothing of the last one stays. */
  id: number;
  table: Table;
  /** It stays when another table is opened. Otherwise it's the one tab that
   *  shows whatever table was clicked last. */
  kept: boolean;
}

/** The tab with the editor. There's always one, and it comes first. */
export const QUERY = "query";

export interface Tabs {
  data: DataTab[];
  /** The id of the tab in front. */
  front: number | typeof QUERY;
  /** The id the next tab gets. */
  next: number;
}

export const noTabs: Tabs = { data: [], front: QUERY, next: 1 };

/** Shows a table: in its own tab when it has one, else in the tab that isn't
 *  kept, else in a new tab. `keep` is for a table that was asked for twice. */
export function openTable(tabs: Tabs, table: Table, keep = false): Tabs {
  const own = tabs.data.find((t) => t.table.id === table.id);
  if (own) return { ...tabs, front: own.id, data: keep && !own.kept ? tabs.data.map((t) => (t === own ? { ...t, kept: true } : t)) : tabs.data };
  const tab: DataTab = { id: tabs.next, table, kept: keep };
  const spare = tabs.data.findIndex((t) => !t.kept);
  return { data: spare < 0 ? [...tabs.data, tab] : tabs.data.map((t, i) => (i === spare ? tab : t)), front: tab.id, next: tabs.next + 1 };
}

/** Makes a tab stay. */
export function keep(tabs: Tabs, id: number): Tabs {
  const tab = tabs.data.find((t) => t.id === id);
  return !tab || tab.kept ? tabs : { ...tabs, data: tabs.data.map((t) => (t === tab ? { ...t, kept: true } : t)) };
}

export const show = (tabs: Tabs, front: Tabs["front"]): Tabs => (front === QUERY || tabs.data.some((t) => t.id === front) ? { ...tabs, front } : tabs);

/** Closes a tab. When it was in front, the one after it comes forward, else the one before. */
export function close(tabs: Tabs, id: number): Tabs {
  const at = tabs.data.findIndex((t) => t.id === id);
  if (at < 0) return tabs;
  const data = tabs.data.filter((t) => t.id !== id);
  return { ...tabs, data, front: tabs.front === id ? (data[at] ?? data[at - 1])?.id ?? QUERY : tabs.front };
}
