---
status: dropped
why: no CJK titles reported; the fix would be upstream in corsett.
---

# corsett counts chars, not display width: CJK and emoji titles misalign

Moved from GitHub #11.

corsett fits columns with `chars().count()`. CJK ideographs take two columns and emoji vary, so `mdma search` and `mdma view` misalign for such titles; an ASCII-only library is unaffected. The fix probably belongs upstream in corsett (https://github.com/johlrogge/corsett.git), with `track_formatter` taking its new tag. Done when CJK and emoji titles line up.

Closed without doing: no CJK titles reported; the fix would be upstream in corsett.
