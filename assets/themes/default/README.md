# Bundled default theme

`Catppuccin Frappe.tmTheme` is the TUI's default syntax theme. It lives in the
source tree rather than only in the `assets/themes/Catppuccin` submodule, so a
checkout that has not initialized the optional theme submodules still builds
with a usable default.

The file is an unmodified copy of `Catppuccin Frappe.tmTheme` from Catppuccin's
bat themes:

- Upstream: <https://github.com/catppuccin/bat> at commit
  `6810349b28055dce54076712fc05fc68da4b8ec0`, the commit named by the
  `catppuccin-bat-sub` mirror's README.
- Vendored from the `assets/themes/Catppuccin` submodule at commit
  `ccf194fdc9322d3566a7a178817763434c0dd088` (`chore: bump to 6810349`,
  2025-07-04), whose configured URL is
  <https://github.com/SchweGELBin/catppuccin-bat-sub>.
- Verified byte-identical to the upstream file at the commit above
  (SHA-256 `3446d8a3cfb9eb559bc65a3894e6ae8f3579030fac6130c4f96ff524f3e2784f`).

License: MIT, Copyright (c) 2021 Catppuccin. See `LICENSE` in this directory.

When the `Catppuccin` submodule is present, its copy of the theme is loaded
after this one under the same name, so the submodule's file is the one used in
a full checkout.
