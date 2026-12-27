/**
 * The paste preview's Move All To dialog: a path inside the destination, typed, picked from the list of
 * folders below the field or chosen with the folder chooser, with a note when it names a folder that does
 * not exist yet (the paste creates it).
 */
import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { choosePath } from "@/platform/choosePath";
import { tx } from "@/platform/i18n";
import { isImeKey } from "@/platform/ime";
import { call, commands, isErrorKind } from "@/platform/ipc";
import { Button, Dialog, Input, List, listNavigate, Popup, T } from "@/ui";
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
  if (/^(\/|.:)/.test(v) || v.split("/").includes("..")) return null;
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

/** The typed path split at its last `/`: the folder listed below the field, and the start of a name in it. */
function listedAt(value: string, root: string): { dir: string; name: string } | null {
  if (destinationInput(value, root) === null) return null;
  const [v, r] = [value.trimStart(), root].map((p) => p.replace(/\\/g, "/")) as [string, string];
  const top = `${r.replace(/\/+$/, "")}/`;
  const rel = `${v}/` === top ? "" : v.startsWith(top) ? v.slice(top.length) : v;
  const cut = rel.lastIndexOf("/") + 1;
  return { dir: rel.slice(0, cut), name: rel.slice(cut) };
}

const joinRoot = (root: string, rel: string) => (rel ? `${root.replace(/[\\/]+$/, "")}/${rel}` : root);

/** Asks for the folder the paste goes in, relative to `root` (`current` now). Null when cancelled. */
export function askDestination(root: string, current: string): Promise<string | null> {
  return new Promise((resolve) => {
    const done = (to: string | null) => {
      close();
      resolve(to);
    };
    const close = openDialog(() => <DestinationDialog root={root} current={current} onDone={done} />);
  });
}

export function DestinationDialog({
  root,
  current,
  onDone,
}: {
  root: string;
  current: string;
  onDone: (to: string | null) => void;
}) {
  const id = useId();
  const [value, setValue] = useState(current);
  // The last folder checked on disk: missing (the paste creates it), a file in the way, or a folder.
  const [checked, setChecked] = useState<{ folder: string; kind: "missing" | "file" | "dir" } | null>(null);
  // Bumped after the chooser returns: it may have created the folder.
  const [recheck, setRecheck] = useState(0);
  const area = useRef<HTMLDivElement>(null);
  const [listing, setListing] = useState(true);
  // Until something is typed the list shows the root's folders, not those matching the folder set now.
  const [edited, setEdited] = useState(false);
  const [active, setActive] = useState(-1);
  const [found, setFound] = useState<{ query: string; folders: string[] } | null>(null);
  const at = edited ? listedAt(value, root) : { dir: "", name: "" };
  // `./` keeps the lookup to this root (not web or package folders); the backend decodes percent signs.
  const query = listing && at ? `./${at.dir}${at.name.startsWith(".") ? "." : ""}`.replaceAll("%", "%25") : null;
  const folders =
    at && found && found.query === query
      ? found.folders.filter((f) => f.toLowerCase().startsWith(at.name.toLowerCase()))
      : [];
  const shown = folders.length > 0;
  const to = destinationInput(value, root);
  const folder = to;
  const state = folder && checked?.folder === folder ? checked.kind : null;
  const error =
    to === null ? tx("Enter a path inside the destination.") : state === "file" ? notAFolder(folder ?? "") : null;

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

  // One folder is read per level; typing filters what was read.
  useEffect(() => {
    if (query === null) return;
    let live = true;
    call(commands.pathCompletions(`${root}/_`, query))
      // Not a name the field would read as another path (outer spaces, a backslash).
      .then((all) => all.filter((f) => f.dir && f.name !== ".git" && destinationInput(f.name, root) === f.name))
      .then((dirs) => dirs.map((f) => f.name))
      .catch(() => [])
      .then((names) => live && setFound({ query, folders: names }));
    return () => {
      live = false;
    };
  }, [root, query]);

  const close = () => {
    setListing(false);
    setActive(-1);
  };
  const type = (next: string) => {
    setValue(next);
    setEdited(true);
    setActive(-1);
    setListing(true);
  };
  const choose = (name: string) => type(`${at?.dir ?? ""}${name}/`);
  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (isImeKey(e.nativeEvent) || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    const picked = shown ? folders[active] : undefined;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (shown) setActive(listNavigate(e.key, { items: folders, active, wrap: true }) ?? active);
      else setListing(true);
    } else if (picked && (e.key === "Enter" || e.key === "Tab")) {
      e.preventDefault();
      e.stopPropagation();
      choose(picked);
    }
  };

  const browse = async () => {
    const start = folder != null && missing !== folder ? joinRoot(root, folder) : root;
    const picked = await choosePath({ directory: true, title: tx("Choose Destination Folder"), defaultPath: start });
    if (!picked) return;
    setRecheck((n) => n + 1);
    const rel = chosenFolder(picked, root);
    type(rel ?? picked);
    close();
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
        {/* The list opens below the note, so it never covers what will be created. */}
        <div ref={area} className={clipStyles.destinationArea}>
          <div className={styles.cloneDirRow}>
            <Input
              id={id}
              className={styles.cloneDirInput}
              data-autofocus
              autoSelect
              mono
              role="combobox"
              aria-autocomplete="list"
              aria-expanded={shown}
              aria-controls={shown ? `${id}-list` : undefined}
              aria-activedescendant={shown && folders[active] ? `${id}-list-${active}` : undefined}
              value={value}
              invalid={!!error}
              aria-describedby={`${id}-note`}
              onChange={(e) => type(e.target.value)}
              onKeyDown={onKeyDown}
              onClick={() => setListing(true)}
              onBlur={close}
            />
            <Button aria-label={tx("Browse for the destination folder")} onClick={() => void browse()}>
              <T>Browse…</T>
            </Button>
          </div>
          <div id={`${id}-note`} className={clipStyles.destinationNote}>
            {error ? (
              <div className={styles.error}>{error}</div>
            ) : missing ? (
              <div className={clipStyles.newFolder}>{willCreate(missing)}</div>
            ) : to === "" ? (
              <div className={styles.hint}>{atRoot(root)}</div>
            ) : null}
          </div>
        </div>
        <Popup
          open={shown}
          anchor={area}
          matchWidth
          role="presentation"
          autoFocus={false}
          restoreFocus={false}
          onClose={close}
          className={styles.prefixPopup}
        >
          <div style={{ height: Math.min(folders.length, 8) * 24 }}>
            <List
              id={`${id}-list`}
              items={folders}
              getKey={(name) => name}
              activeIndex={active}
              onActivate={choose}
              focusable={false}
              aria-label={tx("Folders")}
              className={styles.prefixList}
              renderItem={(name) => (
                <span className={styles.targetName} title={name}>
                  {name}
                </span>
              )}
            />
          </div>
        </Popup>
      </form>
    </Dialog>
  );
}

function notAFolder(path: string): string {
  return tx`${path} is a file, not a folder.`;
}

function atRoot(root: string): string {
  return tx`Restores in the destination root ${root}`;
}

function willCreate(folder: string): string {
  return tx`Will create the folder ${folder}`;
}
