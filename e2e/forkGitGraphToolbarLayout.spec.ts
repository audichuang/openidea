/**
 * Fork: the Git Graph toolbar keeps a usable Find field and every button on screen when the
 * editor is narrow (#80), and the checked-out branch's label stays readable. Git is stubbed at the IPC layer.
 */
import type { Page } from "@playwright/test";
import { expect, stubDesktop, test } from "./fixtures";

// The rows' scrollbar takes room the header has to leave free too; headless Chromium hides it.
test.use({ launchOptions: { ignoreDefaultArgs: ["--hide-scrollbars"] } });

/** `tips`: branch tips that all fork from the last commit, each on a lane of its own; 0: five commits in a line. */
async function openGitGraph(page: Page, tips = 0) {
  await stubDesktop(page);
  await page.evaluate(async (tips) => {
    const root = "/dev/acme-api";
    const id = (i: number) => i.toString(16).padStart(40, "0");
    const count = tips ? tips + 1 : 5;
    const commits = Array.from({ length: count }, (_, i) => ({
      id: id(i),
      shortId: id(i).slice(-8),
      parents: i + 1 < count ? [id(tips ? tips : i + 1)] : [],
      refs: i === 0 ? ["HEAD", "main", "origin/main"] : [],
      author: "Author",
      email: "author@example.com",
      timeMs: count - i,
      summary: `Commit ${i} with a subject longer than a narrow list has room for`,
      message: `Commit ${i}`,
    }));
    const h = window.__ipc.handlers;
    h.vcs_log = ({ query }) => {
      const { skip, limit, range } = query as { skip: number; limit: number; range?: string };
      return range ? [] : commits.slice(skip, limit ? skip + limit : undefined);
    };
    h.vcs_log_refs = () => ({});
    h.vcs_branches = () => [];
    h.vcs_tags = () => [];
    h.vcs_remotes = () => [];
    h.vcs_branch_info = () => ({
      head: "main",
      headCommit: id(0),
      upstream: null,
      ahead: 0,
      behind: 0,
      operation: null,
    });
    h.vcs_config_get = () => null;
    h.graph_stashes = () => [];
    h.graph_working_state = () => ({ staged: 0, unstaged: 0, untracked: 0, conflicted: 0, files: 0 });
    h.graph_bisect_state = () => ({ active: false, current: null, culprit: null, output: "" });
    const heads = { [root]: { head: "main", headCommit: id(0) } };
    const storeModule = "/src/features/vcs/store.ts";
    const { useVcs } = await import(/* @vite-ignore */ storeModule);
    useVcs.setState({ available: true, root, repo: root, roots: [root], branchesLoaded: true, heads });
    const contextModule = "/src/platform/context.ts";
    const { setContext } = await import(/* @vite-ignore */ contextModule);
    setContext("vcsAvailable", true);
    const actionsModule = "/src/platform/actions.ts";
    const { executeAction } = await import(/* @vite-ignore */ actionsModule);
    await executeAction("gitGraph.open");
  }, tips);
}

test("Git Graph toolbar keeps Find usable and its buttons visible when narrow", async ({ workbench: page }) => {
  await openGitGraph(page);
  const toolbar = page.getByRole("toolbar", { name: "Git Graph", exact: true });
  const find = toolbar.getByRole("textbox", { name: "Find commit", exact: true });
  await expect(find).toBeVisible();
  await page.setViewportSize({ width: 560, height: 600 });

  await expect
    .poll(() =>
      toolbar.evaluate((element) => {
        const bounds = element.getBoundingClientRect();
        const search = element.querySelector('input[aria-label="Find commit"]')!.parentElement!.getBoundingClientRect();
        const buttons = [...element.querySelectorAll("button")].every((button) => {
          const box = button.getBoundingClientRect();
          return box.width > 0 && box.left >= bounds.left && box.right <= bounds.right;
        });
        return { search: search.width >= 100, buttons };
      }),
    )
    .toEqual({ search: true, buttons: true });

  // The field shrinks first: the buttons never wrap to a second row while it is still at full width.
  await page.setViewportSize({ width: 1600, height: 600 });
  await expect.poll(() => find.evaluate((el) => el.parentElement!.getBoundingClientRect().width)).toBe(260);
  const oneRow = (await toolbar.boundingBox())!.height;
  for (let width = 1550; width >= 600; width -= 50) {
    await page.setViewportSize({ width, height: 600 });
    const search = await find.evaluate((el) => el.parentElement!.getBoundingClientRect().width);
    const wrapped = (await toolbar.boundingBox())!.height > oneRow;
    if (wrapped) expect(search, `wrapped at ${width}px`).toBeLessThan(260);
  }
});

for (const width of [864, 657])
  test(`Git Graph names the checked-out branch in a ${width}px window`, async ({ workbench: page }) => {
    await page.setViewportSize({ width, height: 600 });
    await openGitGraph(page);
    const main = page.getByRole("grid", { name: "Commits" }).getByRole("button", { name: "main", exact: true });
    await expect(main).toBeVisible();
    const readable = () =>
      main.evaluate((el) => {
        const text = el.querySelector("span")!;
        // The name's own width: `scrollWidth` rounds, and a fraction of a pixel short already draws an ellipsis.
        const name = document.createRange();
        name.selectNodeContents(text);
        const [label, column] = [el.getBoundingClientRect(), el.parentElement!.parentElement!.getBoundingClientRect()];
        const whole = name.getBoundingClientRect().width <= text.getBoundingClientRect().width;
        return whole && label.left >= column.left && label.right <= column.right;
      });
    await expect.poll(readable).toBe(true);
  });

for (const tips of [0, 45])
  test(`Git Graph gives up its last columns before the description (${tips || 1} lanes)`, async ({
    workbench: page,
  }) => {
    await openGitGraph(page, tips);
    const grid = page.getByRole("grid", { name: "Commits" });
    await expect(grid.locator("[data-entry]").first()).toBeVisible();
    const layout = () =>
      grid.evaluate((el) => {
        const header = el.previousElementSibling!;
        const columns = (row: Element) => {
          const top = row.getBoundingClientRect();
          return [...row.children]
            .map((cell) => cell.getBoundingClientRect())
            .filter((box) => (box.top + box.bottom) / 2 < top.bottom && box.width > 0)
            .map((box) => [Math.round(box.left - top.left), Math.round(box.width)]);
        };
        return {
          header: columns(header),
          row: columns(el.querySelector("[data-entry]")!),
          sideways: el.scrollWidth > el.clientWidth,
        };
      });
    const counts: number[] = [];
    for (let width = 1600; width >= 600; width -= 10) {
      await page.setViewportSize({ width, height: 600 });
      const { header, row, sideways } = await layout();
      expect(header, `header and rows at ${width}px`).toEqual(row);
      expect(sideways, `sideways scrolling at ${width}px`).toBe(false);
      expect(row[1]?.[1], `description at ${width}px`).toBeGreaterThanOrEqual(150);
      counts.push(row.length);
    }
    expect(counts, "columns only disappear as the list narrows").toEqual(counts.toSorted((a, b) => b - a));
    expect(counts.at(-1)).toBe(2);
    await page.setViewportSize({ width: 1600, height: 600 });
    await expect.poll(async () => (await layout()).row.length).toBe(5);
  });
