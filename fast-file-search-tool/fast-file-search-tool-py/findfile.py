#!/usr/bin/env python3

import argparse
import json
import re
import sys
from pathlib import Path

def search_file(path: Path, pattern: re.Pattern[str]) -> int:
    matches = 0

    with path.open("r", encoding="utf-8", errors="replace") as file:
        if path.suffix.lower() == ".json":
            try:
                data = json.load(file)
            except json.JSONDecodeError:
                data = None

            records = [data] if isinstance(data, dict) else data
            if isinstance(records, list) and all(isinstance(record, dict) for record in records):
                for record_number, record in enumerate(records, start=1):
                    line = json.dumps(record, ensure_ascii=False)
                    if pattern.search(line):
                        print(f"{path}:{record_number}:{line}")
                        matches += 1
                return matches

            file.seek(0)

        for line_number, line in enumerate(file, start=1):
            if pattern.search(line):
                print(f"{path}:{line_number}:{line.rstrip()}")
                matches += 1

    return matches

def main() -> int:
    parser = argparse.ArgumentParser(
        description="Recursively search log records and text lines for text or a regex."
    )

    parser.add_argument(
        "--regex",
        action="store_true",
        help="Interpret the pattern as a regular expression."
    )
    
    parser.add_argument(
        "pattern",
        help="Case-insensitive text, or a case-sensitive pattern with --regex."
    )
    
    parser.add_argument(
        "directory",
        type=Path,
        help="The directory to search."
    )

    args = parser.parse_args()
    if not args.directory.is_dir():
        parser.error("directory must be an existing directory")

    try:
        if args.regex:
            pattern = re.compile(args.pattern)
        else:
            pattern = re.compile(re.escape(args.pattern), re.IGNORECASE)
    except re.error as exc:
        parser.error(f"invalid regular expression: {exc}")

    total_matches = 0
    had_error = False

    try:
        for path in args.directory.rglob("*"):
            if not path.is_file():
                continue

            try:
                total_matches += search_file(path, pattern)
            except (OSError, UnicodeError) as exc:
                had_error = True
                print(
                    f"filefind: {path}: {exc}",
                    file=sys.stderr,
                )
    except OSError as exc:
        had_error = True
        print(f"filefind: traversal failed: {exc}", file=sys.stderr)

    if total_matches == 0:
        print("filefind: no matches found", file=sys.stderr)
    # 0 = found matches, 1 = no matches, 2 = an error occurred.
    
    if had_error:
        return 2
    return 0 if total_matches > 0 else 1

if __name__ == "__main__":
    sys.exit(main())
