#!/usr/bin/env python3
"""Check that the footprints and pads referenced by KiCad netlists exist.

Every `footprint` of a `comp` must be loadable from the installed footprint
libraries (or the project's libraries in `libs/footprints`, or those given with `--footprints`),
and every `pin` of a `node` must be a pad number of that footprint.
The import into pcbnew itself is checked by `check_netlist_import.py`.

Usage: python3 tools/check_netlist_footprints.py [--footprint-dir DIR] [--footprints DIR]... NETLIST...
"""

import argparse
import sys

import pcbnew

from kicad_netlist import KICAD_FOOTPRINT_DIR, add_footprint_dirs, footprint_lib_path, read


def check(path, footprint_dir):
    netlist = read(path)
    problems = []
    pads_by_ref = {}
    for ref, comp in netlist.components.items():
        library, colon, name = comp.footprint.partition(":")
        if not colon:
            problems.append(f"{ref}: {comp.footprint!r} is not a footprint, Library:Name")
            continue
        lib_path = footprint_lib_path(library, footprint_dir)
        # FootprintLoad raises for a library that does not exist.
        footprint = pcbnew.FootprintLoad(str(lib_path), name) if lib_path.is_dir() else None
        if footprint is None:
            problems.append(f"{ref}: footprint {library}:{name} not found")
            continue
        pads_by_ref[ref] = {pad.GetNumber() for pad in footprint.Pads()}
    for (ref, pin), node in netlist.nodes.items():
        if ref in pads_by_ref and pin not in pads_by_ref[ref]:
            problems.append(f"{ref}: pad {pin!r} (net {node.net!r}) not in the footprint")
    return problems


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--footprint-dir", default=str(KICAD_FOOTPRINT_DIR),
                        help="the libraries of KiCad (default: %(default)s)")
    parser.add_argument("--footprints", metavar="DIR", action="append", default=[],
                        help="also use the libraries DIR/*.pretty, e.g. those of your project "
                             "(repeatable)")
    parser.add_argument("netlists", nargs="+")
    args = parser.parse_args()
    try:
        for message in add_footprint_dirs(args.footprints, args.footprint_dir):
            print(message)
    except ValueError as error:
        parser.error(str(error))
    failed = False
    for path in args.netlists:
        problems = check(path, args.footprint_dir)
        for problem in problems:
            print(f"{path}: {problem}")
        failed |= bool(problems)
        if not problems:
            print(f"{path}: ok")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
