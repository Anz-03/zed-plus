#!/usr/bin/env python3
import json
import os
import re
import shutil

CACHE_DIR = "/Users/andrew/workspace/better_zed/_assets_cache/vscode-seti"
SETI_JSON = os.path.join(CACHE_DIR, "vs-seti-icon-theme.json")
SETI_SVGS = os.path.join(CACHE_DIR, "seti-ui", "icons")

OUT_DIR = "/Users/andrew/workspace/better_zed/zed-multirepo/assets/icons/seti"
OUT_ICONS_DIR = os.path.join(OUT_DIR, "icons")
OUT_JSON = os.path.join(OUT_DIR, "vs-seti-icon-theme.json")

# Language ID -> file extensions fallback (only fills extensions not already in fileExtensions)
LANG_ID_EXTENSIONS = {
    "bat": ["bat", "cmd"],
    "c": ["c", "h"],
    "clojure": ["clj", "cljs", "cljc", "edn"],
    "coffeescript": ["coffee"],
    "cpp": ["cpp", "cc", "cxx", "hpp", "hh", "hxx", "ipp", "tpp", "inl"],
    "csharp": ["cs", "csx"],
    "css": ["css"],
    "cuda-cpp": ["cu", "cuh"],
    "dart": ["dart"],
    "dockerfile": ["dockerfile"],
    "dotenv": ["env"],
    "fsharp": ["fs", "fsi", "fsx"],
    "go": ["go"],
    "graphql": ["graphql", "gql"],
    "groovy": ["groovy", "gradle"],
    "handlebars": ["hbs", "handlebars"],
    "haskell": ["hs", "lhs"],
    "html": ["html", "htm"],
    "ignore": ["gitignore", "dockerignore", "npmignore"],
    "ini": ["ini", "cfg", "conf"],
    "jade": ["jade", "pug"],
    "java": ["java"],
    "javascript": ["js", "mjs", "cjs"],
    "javascriptreact": ["jsx"],
    "json": ["json"],
    "jsonc": ["jsonc"],
    "julia": ["jl"],
    "kotlin": ["kt", "kts"],
    "less": ["less"],
    "lua": ["lua"],
    "makefile": ["mk", "mak"],
    "markdown": ["md", "markdown", "mdx"],
    "objective-c": ["m"],
    "objective-cpp": ["mm"],
    "ocaml": ["ml", "mli"],
    "perl": ["pl", "pm"],
    "php": ["php"],
    "powershell": ["ps1", "psm1", "psd1"],
    "properties": ["properties"],
    "python": ["py", "pyi", "pyw"],
    "r": ["r", "R"],
    "ruby": ["rb"],
    "rust": ["rs"],
    "sass": ["sass"],
    "scala": ["scala", "sc"],
    "scss": ["scss"],
    "shellscript": ["sh", "bash", "zsh", "fish"],
    "sql": ["sql"],
    "stylus": ["styl"],
    "svelte": ["svelte"],
    "swift": ["swift"],
    "tex": ["tex", "sty", "cls"],
    "toml": ["toml"],
    "typescript": ["ts", "mts", "cts"],
    "typescriptreact": ["tsx"],
    "vue": ["vue"],
    "xml": ["xml", "xsd", "xsl", "plist"],
    "yaml": ["yaml", "yml"],
    "zig": ["zig"],
}

# Common uppercase/mixed-case filename aliases for case-sensitive stem lookup
COMMON_CASE_VARIANTS = {
    "readme.md": ["README.md", "README.MD", "Readme.md"],
    "readme.txt": ["README.txt", "README.TXT"],
    "readme": ["README"],
    "changelog.md": ["CHANGELOG.md", "Changelog.md"],
    "changelog.txt": ["CHANGELOG.txt"],
    "changelog": ["CHANGELOG"],
    "license": ["LICENSE", "License", "LICENSE.md", "LICENSE.txt", "LICENCE"],
    "dockerfile": ["Dockerfile", "DOCKERFILE"],
    "makefile": ["Makefile", "MAKEFILE", "GNUmakefile"],
    "cmakelists.txt": ["CMakeLists.txt"],
    "cargo.toml": ["Cargo.toml"],
    "cargo.lock": ["Cargo.lock"],
    "gemfile": ["Gemfile"],
    "rakefile": ["Rakefile"],
    "podfile": ["Podfile"],
    "vagrantfile": ["Vagrantfile"],
    "justfile": ["Justfile"],
    "contributing.md": ["CONTRIBUTING.md"],
    "codeowners": ["CODEOWNERS"],
}


def resolve_svg_source(def_key: str, available_svgs: set[str]) -> str:
    name = def_key.lstrip("_")
    if name.endswith("_light"):
        name = name[:-6]
    if name in available_svgs:
        return name
    base = re.sub(r"_\d+$", "", name)
    if base in available_svgs:
        return base
    raise ValueError(f"Cannot resolve SVG for icon definition key: {def_key}")


def colorize_svg(svg_text: str, color: str) -> str:
    # Replace non-'none' fill attributes on elements with the target color
    def repl_fill(match):
        val = match.group(1).strip().lower()
        if val == "none":
            return match.group(0)
        return f'fill="{color}"'

    out = re.sub(r'fill="([^"]*)"', repl_fill, svg_text)
    out = re.sub(
        r"fill:\s*([^;\"]+)",
        lambda m: m.group(0) if m.group(1).strip().lower() == "none" else f"fill:{color}",
        out,
    )

    # Ensure root <svg ...> has fill="<color>" so elements without explicit fill inherit it
    def add_root_fill(match):
        tag = match.group(0)
        if re.search(r'\bfill="', tag):
            return tag
        return tag[:-1] + f' fill="{color}">'

    out = re.sub(r"<svg\b[^>]*>", add_root_fill, out, count=1)
    return out


def main():
    with open(SETI_JSON, "r", encoding="utf-8") as f:
        data = json.load(f)

    available_svgs = {
        os.path.splitext(fn)[0]
        for fn in os.listdir(SETI_SVGS)
        if fn.endswith(".svg")
    }

    if os.path.exists(OUT_DIR):
        shutil.rmtree(OUT_DIR)
    os.makedirs(OUT_ICONS_DIR, exist_ok=True)

    icon_defs = data["iconDefinitions"]
    generated_svgs = {}  # def_key -> relative path "./icons/<name>.svg"

    def ensure_icon_svg(def_key: str) -> str:
        if def_key in generated_svgs:
            return generated_svgs[def_key]
        info = icon_defs[def_key]
        color = info.get("fontColor", "#d4d7d6")
        src_name = resolve_svg_source(def_key, available_svgs)
        src_path = os.path.join(SETI_SVGS, f"{src_name}.svg")
        with open(src_path, "r", encoding="utf-8") as sf:
            raw_svg = sf.read()
        colored = colorize_svg(raw_svg, color)
        out_name = def_key.lstrip("_") + ".svg"
        out_path = os.path.join(OUT_ICONS_DIR, out_name)
        with open(out_path, "w", encoding="utf-8") as of:
            of.write(colored)
        rel = f"./icons/{out_name}"
        generated_svgs[def_key] = rel
        return rel

    # Generate folder icons for dark and light
    folder_src = os.path.join(SETI_SVGS, "folder.svg")
    with open(folder_src, "r", encoding="utf-8") as ff:
        folder_raw = ff.read()
    with open(os.path.join(OUT_ICONS_DIR, "folder_dark.svg"), "w", encoding="utf-8") as f:
        f.write(colorize_svg(folder_raw, "#90a4ae"))
    with open(os.path.join(OUT_ICONS_DIR, "folder_light.svg"), "w", encoding="utf-8") as f:
        f.write(colorize_svg(folder_raw, "#6e7681"))

    def build_theme(theme_name: str, appearance: str, ext_map: dict, name_map: dict, lang_map: dict, default_def: str, folder_icon: str):
        file_icons = {}
        file_suffixes = {}
        file_stems = {}

        def register_def(def_key: str) -> str:
            icon_key = def_key.lstrip("_")
            rel = ensure_icon_svg(def_key)
            file_icons[icon_key] = {"path": rel}
            return icon_key

        default_rel = ensure_icon_svg(default_def)
        file_icons["default"] = {"path": default_rel}
        file_icons["file"] = {"path": default_rel}

        for ext, def_key in sorted(ext_map.items()):
            if def_key not in icon_defs:
                continue
            icon_key = register_def(def_key)
            file_suffixes[ext] = icon_key

        for lang_id, def_key in sorted(lang_map.items()):
            if def_key not in icon_defs:
                continue
            exts = LANG_ID_EXTENSIONS.get(lang_id, [])
            if not exts:
                continue
            icon_key = register_def(def_key)
            for ext in exts:
                if ext not in file_suffixes:
                    file_suffixes[ext] = icon_key

        # Ensure CMake / Cargo / common stems are well covered
        extra_stems = {}
        if "cmake" in file_suffixes:
            extra_stems["CMakeLists.txt"] = file_suffixes["cmake"]
        if "rs" in file_suffixes:
            extra_stems["Cargo.toml"] = file_suffixes.get("toml", file_suffixes["rs"])
            extra_stems["Cargo.lock"] = file_suffixes.get("lock", file_suffixes.get("toml", file_suffixes["rs"]))

        for fname, def_key in sorted(name_map.items()):
            if def_key not in icon_defs:
                continue
            icon_key = register_def(def_key)
            file_stems[fname] = icon_key
            for variant in COMMON_CASE_VARIANTS.get(fname.lower(), []):
                if variant not in file_stems:
                    file_stems[variant] = icon_key

        for stem, icon_key in extra_stems.items():
            if stem not in file_stems:
                file_stems[stem] = icon_key

        return {
            "name": theme_name,
            "appearance": appearance,
            "directory_icons": {
                "collapsed": folder_icon,
                "expanded": folder_icon,
            },
            "named_directory_icons": {},
            "file_stems": file_stems,
            "file_suffixes": file_suffixes,
            "file_icons": file_icons,
        }

    dark_theme = build_theme(
        theme_name="VS Code Seti",
        appearance="dark",
        ext_map=data.get("fileExtensions", {}),
        name_map=data.get("fileNames", {}),
        lang_map=data.get("languageIds", {}),
        default_def=data.get("file", "_default"),
        folder_icon="./icons/folder_dark.svg",
    )

    light_src = data.get("light", {})
    # Light theme overrides dark mappings where specified
    light_exts = dict(data.get("fileExtensions", {}))
    light_exts.update(light_src.get("fileExtensions", {}))
    light_names = dict(data.get("fileNames", {}))
    light_names.update(light_src.get("fileNames", {}))
    light_langs = dict(data.get("languageIds", {}))
    light_langs.update(light_src.get("languageIds", {}))

    light_theme = build_theme(
        theme_name="VS Code Seti (Light)",
        appearance="light",
        ext_map=light_exts,
        name_map=light_names,
        lang_map=light_langs,
        default_def=light_src.get("file", "_default_light"),
        folder_icon="./icons/folder_light.svg",
    )

    family = {
        "$schema": "https://zed.dev/schema/icon_themes/v0.2.0.json",
        "name": "VS Code Seti",
        "author": "Microsoft / Jesse Weed (Seti UI)",
        "themes": [dark_theme, light_theme],
    }

    with open(OUT_JSON, "w", encoding="utf-8") as f:
        json.dump(family, f, indent=2, ensure_ascii=False)
        f.write("\n")

    # Verify all referenced icon paths exist
    missing = []
    for theme in family["themes"]:
        for p in [
            theme["directory_icons"]["collapsed"],
            theme["directory_icons"]["expanded"],
        ] + [v["path"] for v in theme["file_icons"].values()]:
            full = os.path.normpath(os.path.join(OUT_DIR, p))
            if not os.path.isfile(full):
                missing.append(p)
    assert not missing, f"Missing icon files: {missing[:10]}"

    print(
        f"Generated {OUT_JSON}: "
        f"{len(generated_svgs) + 2} SVGs, "
        f"dark(stems={len(dark_theme['file_stems'])}, suffixes={len(dark_theme['file_suffixes'])}, icons={len(dark_theme['file_icons'])}), "
        f"light(stems={len(light_theme['file_stems'])}, suffixes={len(light_theme['file_suffixes'])}, icons={len(light_theme['file_icons'])})"
    )


if __name__ == "__main__":
    main()
