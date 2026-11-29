# 8. License under GPL-3.0-or-later

- Status: Accepted
- Date: 2026-11-29

## Context

Tidepool needs a license before code is published. The main options were a copyleft license, which is the norm for GNOME and Flathub desktop apps, or a permissive license such as MIT.

## Decision

Tidepool is licensed under the GNU General Public License, version 3 or any later version (`GPL-3.0-or-later`). The full text is in `LICENSE`, and every crate declares the license in its `Cargo.toml`.

## Consequences

- Anyone who distributes a modified Tidepool must release their changes under the same terms.
- Dependencies must have GPL-3.0-compatible licenses. MIT, Apache-2.0, BSD, ISC, MPL-2.0 and LGPL are all compatible. Dependency licenses will be checked in CI with `cargo deny`.
- The Flathub metainfo file will declare `GPL-3.0-or-later` as the project license.
