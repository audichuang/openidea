import clsx from "clsx";
import { Icon } from "@/ui";
import styles from "./clip.module.css";

/** A tree row's check box that toggles without moving the selection, as in the commit tree. */
export function CheckMark({
  checked,
  indeterminate,
  disabled,
  label,
  onToggle,
}: {
  checked: boolean;
  indeterminate: boolean;
  disabled: boolean;
  label: string;
  onToggle: () => void;
}) {
  return (
    <span
      role="checkbox"
      aria-checked={indeterminate ? "mixed" : checked}
      aria-disabled={disabled}
      aria-label={label}
      className={clsx(styles.check, (checked || indeterminate) && styles.checkOn)}
      onMouseDown={(e) => {
        // Toggling does not move the selection, as in the commit tree.
        if (e.button !== 0) return;
        e.stopPropagation();
        e.preventDefault();
        if (!disabled) onToggle();
      }}
      onDoubleClick={(e) => e.stopPropagation()}
    >
      {indeterminate ? <Icon name="minus" size={10} /> : checked ? <Icon name="check" size={10} /> : null}
    </span>
  );
}
