# Pitfalls

Curated lessons and gotchas. Add an entry when a non-obvious behavior is
discovered; keep entries short and factual.

## 2026-12-15 — `ScanSettings` wire format is enforced strictly

Observed on a Brother printer/scanner (eSCL 2.63) during M0 validation:
scans always came back as a fixed-geometry JPEG from the platen,
regardless of the requested source, DPI, region or format. The root
cause was our `ScanSettings` XML deviating from the wire format used by
established eSCL clients (checked against sane-airscan):

- The ADF `InputSource` value is `Feeder`, not `ADF`.
- `pwg:Version` in `ScanSettings` is always `2.0`, even when the device
  reports a newer eSCL version (e.g. `2.63`) in its capabilities.
  Sending the capabilities version made this Brother device discard the
  whole settings document and fall back to platen defaults; with `2.0`
  the same request scanned both ADF sheets at the requested resolution.
- `ColorMode`, `XResolution`, `YResolution` and `Duplex` live in the
  `scan:` namespace, not `pwg:`.
- `ScanRegion` carries
  `pwg:ContentRegionUnits` = `escl:ThreeHundredthsOfInches` (region
  dimensions are in 1/300 inch, independent of the requested DPI), with
  elements ordered `ContentRegionUnits`, `XOffset`, `YOffset`, `Width`,
  `Height`.
- `Duplex` is sent for every ADF job (`true`/`false`), not only duplex.
- No inter-element whitespace: the pretty-printed form (newlines and
  indentation) was also discarded by this device, falling back to
  platen defaults. The generator emits compact XML with no whitespace
  between elements, matching reference clients byte-for-byte (pinned by
  a unit test).

Devices that reject the settings silently fall back to defaults instead
of returning an error, so a wrong wire format looks like "settings
ignored". The client now generates the sane-airscan-compatible form.

Even with correct settings, do not assume the returned document matches
the request: trust the returned `Content-Type` when naming output
files. The CLI/TUI save with the actual content extension and warn when
it differs from the requested format.

## 2026-12-15 — Brother ADF: premature 404 between pages

The same Brother device answers `404` to the next `NextDocument`
request when it is sent immediately after a page in ADF mode, ending
the batch early (verified in sane-airscan for Brother MFC-L2710DW).
`EsclClient` waits at least one second — or half the previous load
time, whichever is larger — between successive document loads.

Also observed: an ADF job on an empty feeder returns one blank page
instead of an error, and `ScannerAdfLoaded` is only reported once
paper is fully seated against the sensor.
