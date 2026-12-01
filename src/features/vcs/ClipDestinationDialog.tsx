/**
 * The paste preview's Change Destination dialog: a path inside the destination, typed or chosen with the
 * folder chooser, with a note when it names a folder that does not exist yet (the paste creates it).
 */
import { useEffect, useId, useState } from "react";
import { choosePath } from "@/platform/choosePath";
import { tx } from "@/platform/i18n";
import { call, commands, isErrorKind } from "@/platform/ipc";
import { Button, Dialog, Input, T } from "@/ui";
import { openDialog } from "./dialogs";
import styles from "./common.module.css";
import clipStyles from "./clip.module.css";

/** The typed destination as a path relative to `root`, or null when it leaves it. */
export function destinationInput(value: string, root: string): string | null {
  const norm = (p: string) => p.trim().replace(/\\/g, "/").replace(/\/+$/, "");
  let v = norm(value);
  const r = norm(root);
  if (v === r) v = "";
  else if (v.startsWith(`${r}/`)) v = v.slice(r.length + 1);
  if (/^(\/|[A-Za-z]:)/.test(v) || v.split("/").includes("..")) return null;
  return v;
}

/**
 * A path the folder chooser returned, relative to `root`, or null outside it. Unlike typed text it is a real
 * path: nothing is trimmed, and a Windows drive or UNC root compares without case.
 */
export function chosenFolder(picked: string, root: string): string | null {
  const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "");
  const [v, r] = [norm(picked), norm(root)];
  const windows = /^([A-Za-z]:|\/\/)/.test(r);
  const same = (a: string, b: string) => (windows ? a.toLowerCase() === b.toLowerCase() : a === b);
  if (same(v, r)) return "";
  const head = v.slice(0, r.length + 1);
  return same(head, `${r}/`) ? v.slice(r.length + 1) : null;
}

/** The folder a destination puts its files in: the path itself for a folder, its parent for a file. */
export const destinationFolder = (to: string, file: boolean) => (file ? to.split("/").slice(0, -1).join("/") : to);

const joinRoot = (root: string, rel: string) => (rel ? `${root.replace(/[\\/]+$/, "")}/${rel}` : root);

/**
 * Asks where a paste row goes: `current` is its path relative to `root` now; `file` when the row is one
 * file (its name is kept when a folder is chosen). The relative path, or null when cancelled.
 */
export function askDestination(root: string, current: string, file: boolean): Promise<string | null> {
  return new Promise((resolve) => {
    const done = (to: string | null) => {
      close();
      resolve(to);
    };
    const close = openDialog(() => <DestinationDialog root={root} current={current} file={file} onDone={done} />);
  });
}

function DestinationDialog({
  root,
  current,
  file,
  onDone,
}: {
  root: string;
  current: string;
  file: boolean;
  onDone: (to: string | null) => void;
}) {
  const id = useId();
  const [value, setValue] = useState(current);
  // The last folder checked on disk: missing (the paste creates it), a file in the way, or a folder.
  const [checked, setChecked] = useState<{ folder: string; kind: "missing" | "file" | "dir" } | null>(null);
  // Bumped after the chooser returns: it may have created the folder.
  const [recheck, setRecheck] = useState(0);
  const to = destinationInput(value, root);
  const folder = to === null ? null : destinationFolder(to, file);
  const state = folder && checked?.folder === folder ? checked.kind : null;
  const error =
    to === null
      ? tx("Enter a path inside the destination.")
      : file && !to
        ? tx("Enter a file path.")
        : state === "file"
          ? notAFolder(folder ?? "")
          : null;

  // A folder that does not exist yet is created by the paste: say so, so a typo shows at once.
  useEffect(() => {
    if (!folder) return;
    let live = true;
    call(commands.fsEntryKind(joinRoot(root, folder)))
      .then((kind) => live && setChecked({ folder, kind: kind === "dir" ? "dir" : "file" }))
      // Only a path that is not there is "will create"; any other failure says nothing.
      .catch((e: unknown) => live && isErrorKind(e, "notFound") && setChecked({ folder, kind: "missing" }));
    return () => {
      live = false;
    };
  }, [root, folder, recheck]);
  const missing = state === "missing" ? folder : null;

  const browse = async () => {
    const start = folder != null && missing !== folder ? joinRoot(root, folder) : root;
    const picked = await choosePath({ directory: true, title: tx("Choose Destination Folder"), defaultPath: start });
    if (!picked) return;
    setRecheck((n) => n + 1);
    const rel = chosenFolder(picked, root);
    if (rel === null) {
      setValue(picked);
      return;
    }
    // A file keeps the name in the field (its original one when the field has none).
    // Taken from the text as typed: a name entered with a wrong folder is kept too.
    const typed = value.trim().split(/[\\/]/).pop();
    const name = typed || (current.split("/").pop() ?? "");
    setValue(file ? (rel ? `${rel}/${name}` : name) : rel);
  };

  const submit = () => {
    if (!error && to !== null) onDone(to);
  };
  return (
    <Dialog
      open
      title="Change Destination"
      onClose={() => onDone(null)}
      width={520}
      buttons={[
        { label: "OK", role: "default", disabled: !!error, onClick: submit },
        { label: "Cancel", role: "cancel" },
      ]}
    >
      <form
        className={styles.form}
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <label htmlFor={id} className={styles.fieldLabel}>
          <T>Path in the destination</T>
        </label>
        <div className={styles.cloneDirRow}>
          <Input
            id={id}
            className={styles.cloneDirInput}
            data-autofocus
            autoSelect
            mono
            value={value}
            invalid={!!error}
            aria-describedby={`${id}-note`}
            onChange={(e) => setValue(e.target.value)}
          />
          <Button aria-label={tx("Browse for the destination folder")} onClick={() => void browse()}>
            <T>Browse…</T>
          </Button>
        </div>
        <div id={`${id}-note`}>
          {error ? (
            <div className={styles.error}>{error}</div>
          ) : missing ? (
            <div className={clipStyles.newFolder}>{willCreate(missing)}</div>
          ) : null}
        </div>
      </form>
    </Dialog>
  );
}

function notAFolder(path: string): string {
  return tx`${path} is a file, not a folder.`;
}

function willCreate(folder: string): string {
  return tx`Will create the folder ${folder}`;
}
