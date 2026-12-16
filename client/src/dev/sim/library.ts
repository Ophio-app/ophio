// SPDX-License-Identifier: Apache-2.0
import type { Event, LibraryRoot } from "../../protocol/types";
import { ids } from "./scenario";
interface LibraryHost {
  roots: LibraryRoot[];
  files: Record<string, Record<string, string>>;
  emit(event: Event): number;
}
export class SimLibrary {
  readonly modified = new Map<string, number>();
  private uncertain = false;
  private errors = new Map<string, string>();
  constructor(private host: LibraryHost) {
    host.roots.push(
      {
        root_id: "sim-reference",
        label: "Reference",
        host_path: "/home/sam/Shared/reference",
        kind: "notes",
        writable: false,
        project_id: null,
        harness: null,
      },
      {
        root_id: "sim-empty",
        label: "New notebook",
        host_path: "/home/sam/Notes/new",
        kind: "notes",
        writable: true,
        project_id: null,
        harness: null,
      },
    );
    host.files["sim-reference"] = {
      "handbook.md":
        "# Team handbook\n\nKeep changes small and name the behavior they improve.\n\n## Review\n\nRead the diff, run the checks, and record what is still uncertain.\n",
    };
    host.files["sim-empty"] = {};
    Object.assign(host.files[ids.rootInstr] ?? {}, {
      "docs/guides/release.md":
        "# Release checklist\n\nKeep the change small.\n\n## Before you ship\n\n- Read the changes.\n- Run the checks.\n- Write clear release notes.\n\nA release is ready after the computer confirms each check.\n",
      ".hidden.md":
        "# Local notes\n\nHidden files stay in their original folder.\n",
      "docs/archive.md":
        "# Archive\n\n" +
        "A historical release entry with details and links.\n".repeat(14000),
      "docs/metrics.csv": "route,latency_ms\n/orders,24\n/payments,38\n",
      "docs/windows.md": "# Windows notes\r\n\r\nKeep the line endings.\r\n",
      "docs/mixed.md": "# Mixed endings\r\n\nEdit on the computer.\r\n",
    });
  }
  assertRead(rootId: string) {
    if (!this.host.roots.some((r) => r.root_id === rootId))
      throw { code: "not_found", message: "This root is no longer shared." };
    const message = this.errors.get(rootId);
    if (message) throw { code: "permission_denied", message };
  }
  isNativeSetting(rootId: string, path: string): boolean {
    const root = this.host.roots.find((r) => r.root_id === rootId);
    if (!root) return false;
    const full = (path ? `${root.host_path}/${path}` : root.host_path).toLowerCase();
    const gemini = "/home/sam/.gemini";
    if (full === `${gemini}/antigravity-cli/settings.json` ||
        full === `${gemini}/config/config.json` ||
        /^\/home\/sam\/\.gemini\/config\/projects\/[^/]*\.json$/.test(full)) return true;
    const parts = full.split("/");
    return parts.some((part, i) => {
      const customization = /^([._]agents?)$/.test(part) ||
        parts.slice(0, i + 1).join("/") === `${gemini}/config`;
      const entry = parts[i + 1] ?? "";
      return customization && (entry === "hooks" ||
        (i + 2 === parts.length && /^(skills|plugins|rules|agents|hooks|mcp_config)\.json$/.test(entry)));
    });
  }
  /** Read only in Library: Antigravity's settings, and files that make Git or
   * an agent run commands (the computer's `ports::library::protected`, without
   * its case folding, bare repositories or `core.hooksPath` folders). */
  isReadOnly(rootId: string, path: string): boolean {
    if (this.isNativeSetting(rootId, path)) return true;
    const root = this.host.roots.find((r) => r.root_id === rootId);
    if (!root) return false;
    const parts = (path ? `${root.host_path}/${path}` : root.host_path).toLowerCase().split("/");
    return parts.some((part, i) => {
      const next = parts[i + 1];
      const last = i + 2 === parts.length;
      return [".git", ".husky", ".githooks", ".vscode", ".claude-plugin", ".ssh"].includes(part) ||
        [".envrc", ".mcp.json", ".claude.json", ".gitconfig", ".pre-commit-config.yaml", "hooks.json", "gemini-extension.json",
          ".profile", ".bashrc", ".bash_profile", ".bash_login", ".bash_logout", ".zshenv", ".zshrc", ".zprofile", ".zlogin",
          ".zlogout", ".xprofile", ".xinitrc", ".xsessionrc"].includes(part) ||
        (next !== undefined && (
          (part === ".claude" && (next === "hooks" || (last && /^settings.*\.json$/.test(next)))) ||
          (part === ".codex" && (next === "rules" || (last && /\.(toml|json)$/.test(next)))) ||
          (part === ".gemini" && (next === "policies" || (last && next === "settings.json"))) ||
          (part === ".cursor" && last && next.endsWith(".json")) ||
          (part === ".config" && ["git", "autostart", "systemd", "fish", "environment.d"].includes(next)) ||
          (part === "library" && next === "launchagents") ||
          (part === "start menu" && next === "programs") ||
          (["powershell", "windowspowershell"].includes(part) && last && next.endsWith("profile.ps1"))));
    });
  }
  assertWrite(rootId: string, ...paths: string[]) {
    this.assertRead(rootId);
    if (!this.host.roots.find((r) => r.root_id === rootId)?.writable ||
        paths.some((path) => this.isReadOnly(rootId, path)))
      throw { code: "permission_denied", message: "This location is read only." };
  }
  async editOnComputer(
    rootId: string,
    path: string,
    text: string,
  ): Promise<void> {
    const files = this.host.files[rootId];
    if (!files) throw new Error("No such simulated root");
    files[path] = text;
    this.modified.set(`${rootId}/${path}`, Date.now());
    const bytes = new TextEncoder().encode(text),
      hash = await crypto.subtle.digest("SHA-256", bytes);
    const revision = [...new Uint8Array(hash)]
      .map((b) => b.toString(16).padStart(2, "0"))
      .join("");
    this.host.emit({
      type: "library_file_changed",
      root_id: rootId,
      path,
      revision,
    });
  }
  uncertainNextSave(): void {
    this.uncertain = true;
  }
  consumeUncertain(): boolean {
    const next = this.uncertain;
    this.uncertain = false;
    return next;
  }
  deny(
    rootId: string,
    message = "The computer no longer allows reading this folder.",
  ) {
    this.errors.set(rootId, message);
  }
  allow(rootId: string) {
    this.errors.delete(rootId);
  }
}
