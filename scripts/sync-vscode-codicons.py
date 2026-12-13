#!/usr/bin/env python3
"""
Sync official VS Code Codicons (MIT license, microsoft/vscode-codicons) into
Better Zed's `assets/icons/*.svg` directory.

Usage:
  # Download latest verbatim SVGs from GitHub microsoft/vscode-codicons:
  python3 scripts/sync-vscode-codicons.py

  # Or use a local clone of microsoft/vscode-codicons (its src/icons/ folder):
  python3 scripts/sync-vscode-codicons.py --local-dir /path/to/vscode-codicons/src/icons

Note:
  This script ONLY overwrites existing `assets/icons/*.svg` files so Zed's
  `test_no_dangling_icons` and `test_all_icons_exist` tests always pass.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

RAW_BASE_URL = (
    "https://raw.githubusercontent.com/microsoft/vscode-codicons/main/src/icons"
)

# Mapping from Zed `assets/icons/<name>.svg` stem -> VS Code Codicon `<codicon>.svg` stem
ZED_TO_CODICON: dict[str, str] = {
    # Activity Bar & Panels
    "file_tree": "files",
    "magnifying_glass": "search",
    "git_branch": "source-control",
    "list_tree": "list-tree",
    "debug": "debug-alt",
    "server": "remote-explorer",
    "blocks": "extensions",
    "terminal": "terminal",
    "terminal_alt": "terminal",
    # Title Bar & Layout Toggles
    "threads_sidebar_left_open": "layout-sidebar-left",
    "threads_sidebar_left_closed": "layout-sidebar-left-off",
    "threads_sidebar_right_open": "layout-sidebar-right",
    "threads_sidebar_right_closed": "layout-sidebar-right-off",
    "arrow_left": "arrow-left",
    "arrow_right": "arrow-right",
    "arrow_up": "arrow-up",
    "arrow_down": "arrow-down",
    # Chevrons & Tree Controls
    "chevron_right": "chevron-right",
    "chevron_down": "chevron-down",
    "chevron_left": "chevron-left",
    "chevron_up": "chevron-up",
    "list_collapse": "collapse-all",
    # Tabs, Actions & Toolbars
    "close": "close",
    "plus": "add",
    "dash": "remove",
    "check": "check",
    "ellipsis": "ellipsis",
    "ellipsis_vertical": "ellipsis",
    "split": "split-horizontal",
    "split_alt": "split-horizontal",
    "rotate_cw": "refresh",
    "rotate_ccw": "discard",
    "settings": "settings-gear",
    "trash": "trash",
    "copy": "copy",
    "filter": "filter",
    "pin": "pin",
    "pinned": "pinned",
    "maximize": "screen-full",
    "minimize": "screen-normal",
    "history_rerun": "history",
    # Files & Folders
    "folder": "folder",
    "folder_open": "folder-opened",
    "file": "file",
    "file_generic": "file",
    "file_code": "file-code",
    "file_diff": "diff",
    "file_git": "git-commit",
    "file_search": "search",
    # Diagnostics & Status
    "warning": "warning",
    "x_circle": "error",
    "info": "info",
    "bell": "bell",
    "bell_off": "bell-slash",
    "lock_outlined": "lock",
    # Search Modifiers
    "case_sensitive": "case-sensitive",
    "whole_word": "whole-word",
    "regex": "regex",
    "replace": "replace",
    "replace_all": "replace-all",
    # Git & Version Control
    "git_merge": "git-merge",
    "pull_request": "git-pull-request",
    "diff": "diff",
}


def normalize_svg_for_gpui(svg_text: str) -> str:
    """Convert Codicon `currentColor` fills into GPUI-compatible `fill="black"`."""
    svg_text = svg_text.strip()
    svg_text = re.sub(r'fill="currentColor"', 'fill="black"', svg_text)
    if 'fill="' not in svg_text:
        svg_text = svg_text.replace("<svg ", '<svg fill="black" ', 1)
    return svg_text + "\n"


def fetch_codicon_svg(codicon_name: str, local_dir: Path | None) -> str:
    if local_dir is not None:
        path = local_dir / f"{codicon_name}.svg"
        return path.read_text(encoding="utf-8")

    url = f"{RAW_BASE_URL}/{codicon_name}.svg"
    req = urllib.request.Request(url, headers={"User-Agent": "zed-plus-codicon-sync/1.0"})
    with urllib.request.urlopen(req, timeout=15) as resp:
        return resp.read().decode("utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description="Sync VS Code Codicons into Better Zed.")
    parser.add_argument(
        "--local-dir",
        type=Path,
        default=None,
        help="Optional path to local vscode-codicons/src/icons directory",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print planned replacements without writing files",
    )
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    icons_dir = repo_root / "assets" / "icons"
    if not icons_dir.is_dir():
        print(f"Error: icons directory not found: {icons_dir}", file=sys.stderr)
        return 1

    cache: dict[str, str] = {}
    updated = 0
    skipped = 0
    failed = 0

    for zed_stem, codicon_name in ZED_TO_CODICON.items():
        target = icons_dir / f"{zed_stem}.svg"
        if not target.exists():
            print(f"[skip] {target.name} does not exist in assets/icons/")
            skipped += 1
            continue

        if args.dry_run:
            print(f"[dry-run] {target.name} <- codicon:{codicon_name}.svg")
            updated += 1
            continue

        try:
            if codicon_name not in cache:
                cache[codicon_name] = normalize_svg_for_gpui(
                    fetch_codicon_svg(codicon_name, args.local_dir)
                )
            target.write_text(cache[codicon_name], encoding="utf-8")
            print(f"[ok] {target.name} <- codicon:{codicon_name}.svg")
            updated += 1
        except (OSError, urllib.error.URLError) as exc:
            print(f"[err] {target.name} ({codicon_name}): {exc}", file=sys.stderr)
            failed += 1

    print(f"\nDone: updated={updated}, skipped={skipped}, failed={failed}")
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
