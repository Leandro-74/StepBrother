# Pitfalls

Curated lessons and gotchas. Add an entry when a non-obvious behavior is
discovered; keep entries short and factual.

## 2026-12-15 — Some eSCL devices ignore resolution, region and format

Observed on a Brother printer/scanner (eSCL 2.63) during M0 validation with
blank pages:

- Scans requested at 100, 200 and 600 dpi returned identical image
  geometry (1680x2195), and an A5 region produced the same geometry as A4.
  The device appears to ignore `pwg:XResolution`/`pwg:YResolution` and the
  `pwg:ScanRegion` in `ScanSettings`.
- A request for `application/pdf` was answered with `image/jpeg`, even
  though the device advertises PDF in its capabilities.
- An empty ADF still returned one blank page.

Consequences for the client:

- Trust the returned `Content-Type`, not the requested format, when naming
  output files. The CLI saves with the actual content extension and prints
  a warning when it differs from the requested format.
- Do not assume requested DPI or page size is reflected in the returned
  image on every device. Verify against more hardware before relying on
  `ScanRegion` scaling.
