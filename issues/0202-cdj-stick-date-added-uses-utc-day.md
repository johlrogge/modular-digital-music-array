---
status: open
roadmap: cdj
---

# CDJ stick date added uses the UTC day of AddedAt

Moved from GitHub #202.

`components/pioneer_export/src/mapping.rs` `date_added` takes the first 10 characters of the UTC `AddedAt`, so a track added between local midnight and the UTC offset (00:00-01:00 CET, 00:00-02:00 CEST) gets the previous day on the stick. Joakim's real case (2026-12-08) turned out to be different import days, but the stick should still show the local date.

Done when `AddedAt` is converted to the local day (of the machine building the stick, or the node's zone) before writing `date_added`, with a test across the midnight boundary.
