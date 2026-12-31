import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";

const notify = vi.fn();
const call = vi.fn();
const copyText = vi.fn(async (_text: string) => undefined);
const checkoutBranch = vi.fn();

vi.mock("@/workbench/contributions", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/workbench/contributions")>()),
  notifications: () => ({ notify: (n: unknown) => notify(n) }),
}));
vi.mock("@/ui/selectableText", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/ui/selectableText")>()),
  copyText: (text: string) => copyText(text),
}));
vi.mock("../branchOps", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../branchOps")>()),
  checkoutBranch: (...args: unknown[]) => checkoutBranch(...args),
}));
vi.mock("@/platform/ipc", async (importOriginal) => {
  const real = await importOriginal<typeof import("@/platform/ipc")>();
  return {
    ...real,
    call: (p: unknown) => call(p),
    commands: {
      ...real.commands,
      clipCopyBranchBundle: (...copied: unknown[]) => ({ copied }),
      clipPasteBranchBundle: (...pasted: unknown[]) => ({ pasted }),
    },
  };
});

import { copyBranchBundle, pasteClip } from "../clip";
import { VcsDialogHost } from "../dialogs";
import { useVcs } from "../store";

const text = `OpenIDEA branch bundle v1 12 ${"a".repeat(64)} feature/x\nAAAA\n`;

beforeEach(() => {
  vi.clearAllMocks();
  useVcs.setState({ repo: "/r", root: "/r" });
});

async function paste(name: string) {
  render(<VcsDialogHost />);
  const pasted = pasteClip({ dest: "/r", repo: "/r" }, null, Promise.resolve(text));
  const input = await screen.findByRole<HTMLInputElement>("textbox");
  expect(input.value).toBe("feature/x");
  fireEvent.change(input, { target: { value: name } });
  fireEvent.click(screen.getByRole("button", { name: "Restore" }));
  await pasted;
}

it("restores a copied branch under the name asked for and offers to check it out", async () => {
  call.mockResolvedValueOnce({ branch: "feature/y", commits: 3, switched: false });
  await paste("feature/y");
  expect(call.mock.calls[0]![0]).toEqual({ pasted: ["/r", text, "feature/y"] });
  const { level, actions } = notify.mock.calls[0]![0];
  expect(level).toBe("info");
  actions[0].run();
  expect(checkoutBranch).toHaveBeenCalledWith({ name: "feature/y", remote: false }, "/r");
});

it("knows a copied branch whose name has a wide space", async () => {
  render(<VcsDialogHost />);
  const pasted = pasteClip({ dest: "/r", repo: "/r" }, null, Promise.resolve(text.replace("feature/x", "a\u3000b")));
  expect((await screen.findByRole<HTMLInputElement>("textbox")).value).toBe("a\u3000b");
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await pasted;
  expect(call).not.toHaveBeenCalled();
});

it("says why a copied branch was not restored", async () => {
  call.mockRejectedValueOnce(new Error("A branch named 'main' already exists"));
  await paste("main");
  expect(notify.mock.calls[0]![0]).toMatchObject({ level: "error", body: expect.stringContaining("already exists") });
});

it("names the commit the other side needs, and none for an entire history", async () => {
  call.mockResolvedValueOnce({ text, held: null, commits: 3, base: "1234abcd".repeat(5) });
  await copyBranchBundle("topic", false);
  expect(copyText).toHaveBeenCalledWith(text);
  expect(notify.mock.calls[0]![0].title).toContain("needs commit 1234abcd");
  call.mockResolvedValueOnce({ text, held: null, commits: 9, base: null });
  await copyBranchBundle("topic", true);
  expect(notify.mock.calls[1]![0].title).toContain("self-contained");
});
