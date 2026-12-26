/**
 * Fork-owned: the Git Log's branch filter popup as the Git Graph toolbar uses it, provided
 * through `workbench/gitGraphBridge.ts`.
 */
import { useState } from "react";
import type { GraphBranchFilterProps } from "@/workbench/gitGraphBridge";
import { BranchFilterPopup } from "./BranchFilterPopup";
import { ChooseManyPopup } from "./dialogs";

export function GraphBranchFilterPopup({ repo, onSelectMany, onClose, ...rest }: GraphBranchFilterProps) {
  /** The repository the revisions are being chosen for: another one shown meanwhile starts over. */
  const [choosing, setChoosing] = useState<string | null>(null);
  if (choosing === repo)
    return (
      <ChooseManyPopup
        anchor={rest.anchor}
        title="Filter by Branch"
        options={["HEAD", ...rest.branches.filter((b) => !b.name.endsWith("/HEAD")).map((b) => b.name)]}
        initial={rest.selected}
        customLabel="Other revisions (comma-separated):"
        onDone={(branches) => {
          onClose();
          if (branches) onSelectMany(branches);
        }}
      />
    );
  return (
    <BranchFilterPopup
      {...rest}
      repos={[repo]}
      onClose={onClose}
      onSelectMany={() => {
        // The popup hands focus back to what had it when it opened.
        rest.anchor.focus({ preventScroll: true });
        setChoosing(repo);
      }}
    />
  );
}
