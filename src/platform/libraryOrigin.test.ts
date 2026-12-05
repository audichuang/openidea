import { describe, expect, it } from "vitest";
import type { LibrarySourceOrigin } from "./ipc";
import {
  canAttachLibrarySources,
  libraryArchiveLabel,
  libraryOriginContainer,
  libraryOriginTooltip,
  libraryPackageName,
} from "./libraryOrigin";

const origin = (
  archive: string,
  entry: string,
  binaryArchive: string | null = null,
  decompiled = false,
): LibrarySourceOrigin => ({ archive, entry, binaryArchive, decompiled });

describe("libraryOrigin formatting", () => {
  it("formats a decompiled dependency JAR stub with its JAR name and package", () => {
    const o = origin(
      "/m2/org/apache/commons/commons-lang3/3.20.0/commons-lang3-3.20.0.jar",
      "org/apache/commons/lang3/StringUtils.class",
      null,
      true,
    );
    expect(libraryArchiveLabel(o)).toBe("commons-lang3-3.20.0.jar");
    expect(libraryPackageName(o)).toBe("org.apache.commons.lang3");
    expect(libraryOriginContainer(o)).toBe("commons-lang3-3.20.0.jar › org.apache.commons.lang3");
    expect(libraryOriginTooltip(o)).toBe(
      "commons-lang3-3.20.0.jar › org.apache.commons.lang3\n/m2/org/apache/commons/commons-lang3/3.20.0/commons-lang3-3.20.0.jar",
    );
    expect(canAttachLibrarySources(o)).toBe(true);
  });

  it("uses the binary JAR name when real sources are attached", () => {
    const o = origin(
      "/m2/org/apache/commons/commons-lang3/3.20.0/commons-lang3-3.20.0-sources.jar",
      "org/apache/commons/lang3/StringUtils.java",
      "/m2/org/apache/commons/commons-lang3/3.20.0/commons-lang3-3.20.0.jar",
      false,
    );
    expect(libraryArchiveLabel(o)).toBe("commons-lang3-3.20.0.jar");
    expect(libraryOriginContainer(o)).toBe("commons-lang3-3.20.0.jar › org.apache.commons.lang3");
    expect(libraryOriginTooltip(o)).toBe(
      "commons-lang3-3.20.0.jar › org.apache.commons.lang3\n/m2/org/apache/commons/commons-lang3/3.20.0/commons-lang3-3.20.0.jar",
    );
    expect(canAttachLibrarySources(o)).toBe(false);
  });

  it("formats a JDK 9+ src.zip entry with its module name instead of src.zip", () => {
    const o = origin("/jdk21/lib/src.zip", "java.base/java/util/ArrayList.java", "/jdk21/lib/modules", false);
    expect(libraryArchiveLabel(o)).toBe("java.base");
    expect(libraryPackageName(o)).toBe("java.util");
    expect(libraryOriginContainer(o)).toBe("java.base › java.util");
    expect(libraryOriginTooltip(o)).toBe("java.base › java.util\n/jdk21/lib/modules");
  });

  it("formats a JDK 8 rt.jar entry with rt.jar and its package", () => {
    const o = origin("/jdk8/src.zip", "java/lang/String.java", "/jdk8/jre/lib/rt.jar", false);
    expect(libraryArchiveLabel(o)).toBe("rt.jar");
    expect(libraryPackageName(o)).toBe("java.lang");
    expect(libraryOriginContainer(o)).toBe("rt.jar › java.lang");
  });

  it("handles default-package entries, class directories, and Windows paths", () => {
    const root = origin("C:\\m2\\demo-1.0.jar", "TopLevel.class", null, true);
    expect(libraryArchiveLabel(root)).toBe("demo-1.0.jar");
    expect(libraryPackageName(root)).toBe("");
    expect(libraryOriginContainer(root)).toBe("demo-1.0.jar");

    const dir = origin("/libs/classes", "org/demo/Helper.class", null, true);
    expect(libraryArchiveLabel(dir)).toBe("classes");
    expect(libraryOriginContainer(dir)).toBe("classes › org.demo");
    expect(canAttachLibrarySources(dir)).toBe(true);
  });

  it("does not allow attaching sources to JDK archives (rt.jar, lib/modules, ct.sym, src.zip)", () => {
    for (const jdkArchive of [
      "/jdk8/jre/lib/rt.jar",
      "C:\\Program Files\\Java\\jdk8\\jre\\lib\\rt.jar",
      "/jdk21/lib/modules",
      "C:\\jdk21\\lib\\modules",
      "/jdk21/lib/ct.sym",
      "/jdk8/src.zip",
      "/jdk21/lib/src.zip",
    ]) {
      expect(canAttachLibrarySources(origin(jdkArchive, "java/util/List.class", null, true))).toBe(false);
      expect(canAttachLibrarySources(origin("/m2/wrapper.jar", "java/util/List.class", jdkArchive, true))).toBe(false);
    }
    expect(canAttachLibrarySources(origin("/m2/my-rt.jar", "org/demo/A.class", null, true))).toBe(true);
    expect(canAttachLibrarySources(origin("/libs/modules", "org/demo/A.class", null, true))).toBe(true);
  });
});
