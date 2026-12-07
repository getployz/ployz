#!/usr/bin/env python3
import subprocess
import sys
from pathlib import Path

FIX = ("Ployz has no quorum (core/DESIGN.md, Boundaries). Let each Machine decide from its own records "
       "(bet 6, Machine-local authority), or put the single writer in Cloud's Postgres "
       "(bet 6: \"One outside it is free\"). Quorum models belong in core/crates/ployz-verify.")

hits = subprocess.run(
    ["git", "grep", "-nIiE", "quorum|majorit(y|ies)", "--", "core/crates", ":!core/crates/ployz-verify"],
    cwd=Path(__file__).resolve().parent.parent, capture_output=True, text=True,
)
if hits.returncode > 1:
    sys.exit(hits.stderr)
for line in hits.stdout.splitlines():
    print(f"{line}\n  {FIX}")
sys.exit(1 if hits.stdout else 0)
