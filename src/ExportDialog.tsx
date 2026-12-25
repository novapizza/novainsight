import { useState } from "react";
import { Confirm, Segments } from "./parts";
import type { Format } from "./sqlApi";

export function ExportDialog({ onExport, onCancel }: { onExport: (format: Format) => void; onCancel: () => void }) {
  const [kind, setKind] = useState<Format["kind"]>(() => (localStorage.getItem("export") === "json" ? "json" : "csv"));
  const [safe, setSafe] = useState(true);
  const go = () => {
    localStorage.setItem("export", kind);
    onExport(kind === "csv" ? { kind, safe } : { kind });
  };
  return (
    <Confirm title="Export this result" action="Choose file" onCancel={onCancel} onConfirm={go}>
      <Segments label="Format" value={kind} onPick={setKind} options={[["csv", "CSV"], ["json", "JSON"]]} />
      <p className="leading-[18px] font-normal">The query runs again, and every row goes in the file, also those not shown here. Sorting and filtering here don’t apply.</p>
      {kind === "csv" ? (
        <label className="flex items-start gap-2">
          <input type="checkbox" checked={safe} onChange={(e) => setSafe(e.target.checked)} className="mt-0.5 accent-accent" />
          <span>
            Safe to open in a spreadsheet
            <span className="block text-[11px] leading-4 font-normal">Text that would run as a formula gets an apostrophe in front. Turn this off to load the file into another database.</span>
          </span>
        </label>
      ) : (
        <p className="text-[11px] leading-4 font-normal">Numbers, true, false and NULL keep their type.</p>
      )}
    </Confirm>
  );
}
