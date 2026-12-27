---
status: open
roadmap: cdj
---

# Conversion facts: record conversions to skip re-converting

Moved from GitHub #252.
Labels: enhancement

Users noticed slow, repeated conversions on the Pi and the laptop. Record on the source track what a file converted to (audio hash plus conversion settings, to output size and output hash), and look it up before converting: if the output is already known, e.g. on a stick, skip the conversion. The CDJ stick re-export and the dry-run size estimate can use the same facts. They are folded in `library_projection` and owned by the service that converts.

Later, not planned: a conversion cache on the node that shrinks when disk is short, perhaps holding original AIFFs too. Related: #226 and #227 (closed), #167. Done when a conversion whose output is known is skipped.
