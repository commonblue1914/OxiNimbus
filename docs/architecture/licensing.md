# Licensing

OxiNimbus is released under the **Apache License 2.0** from version 0.2.0.
The code it takes from OxiCloud stays under OxiCloud's **MIT** license.
Version 0.1.0 was published under MIT and stays MIT: a license already
given cannot be taken back, and its tag is not moved.

This page records how the two fit together. It is an engineering record,
not legal advice.

## Which files say what

| File | What it is |
|---|---|
| `LICENSE` | The Apache License 2.0, unchanged from apache.org. |
| `NOTICE` | Who holds copyright in OxiNimbus, and that it includes OxiCloud's software under MIT. Apache 2.0 section 4(d) makes anyone who redistributes OxiNimbus keep it. |
| `licenses/OxiCloud-MIT.txt` | OxiCloud's `LICENSE` as it was, byte for byte: its copyright notice and the MIT permission notice. |

The SPDX expression for the whole is `Apache-2.0 AND MIT` (`Cargo.toml`,
the image's `org.opencontainers.image.licenses` label). The OpenAPI and
AsyncAPI documents name Apache-2.0, as they describe OxiNimbus's API.

## Why MIT code can sit inside an Apache 2.0 project

MIT lets anyone use, change, sublicense and redistribute the code on one
condition: the copyright notice and the permission notice go with every
copy. Apache 2.0 asks for more (keep `NOTICE`, state changes, a patent
grant from contributors) but nothing that conflicts with MIT. So the
combined work goes out under Apache 2.0 and carries the MIT notice for
the part that came from OxiCloud. OxiCloud's authors granted MIT only:
the Apache patent grant comes from OxiNimbus's own contributors, not from
them.

No file carries a license header, and there is no file-by-file split
between "OxiCloud's" and "OxiNimbus's" code, since most files hold both.
Read it as: what OxiCloud wrote is MIT, what was added here is Apache 2.0.

## Where the license files must ship

The MIT notice has to be in every copy, a binary one included:

- the container image has `LICENSE`, `NOTICE` and `licenses/` under
  `/usr/share/licenses/oxinimbus/` (`Dockerfile`; `.dockerignore` must not
  exclude them);
- the release archive has them at its top level
  (`.github/workflows/release-binaries.yml`);
- the About dialog links to `LICENSE` and credits OxiCloud.

## Upstream merges

Code merged from OxiCloud later is MIT too, and `NOTICE` already says so.
Upstream's `LICENSE` lives here as `licenses/OxiCloud-MIT.txt`: if
upstream edits its `LICENSE` (a new year, a new holder), apply the edit to
that file and keep ours. If OxiCloud ever moves to a license that Apache
2.0 cannot carry (GPL, AGPL), stop the merge and ask the maintainer:
code from before the change stays MIT, code after it does not come in.

## Dependencies

Checked on 2026-12-30 (874 Rust packages in the lock file, the frontend's
npm tree, the vendored files): everything is MIT, Apache-2.0, BSD, ISC,
Zlib, Unicode-3.0, 0BSD, CC0 or similar, or offers one of those as a
choice. The ones that look otherwise:

- `ittapi`, `ittapi-sys`: `GPL-2.0-only OR BSD-3-Clause`; taken under
  BSD-3-Clause;
- `r-efi`: LGPL is one of three choices; taken under MIT or Apache-2.0;
- `cbindgen` (MPL-2.0): a build tool of `extism`, not linked into the
  server;
- one MPL-2.0 and one CC-BY-4.0 npm package are development tools and are
  not in the built web app; Font Awesome Free's icons (CC BY 4.0) are, and
  are credited in the About dialog.

A new dependency must still be permissive. Apache 2.0 adds one case to
the rule in `AGENTS.md`: a `GPL-2.0-only` library is incompatible with
Apache 2.0 in both directions.

Known gap, older than this change: the binary and the image do not carry
the license texts of the Rust and npm libraries compiled into them, which
most of those licenses ask for. A generated third-party notices file
(`cargo-about` or similar) would close it.
