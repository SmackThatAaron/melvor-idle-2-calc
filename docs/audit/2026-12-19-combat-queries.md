# Combat snapshot stat queries, 2026-12-19

The reported 60,301 combat aggregations cover a Hunting route. This audit counts calls within one fight snapshot only.

- Each side previously needed three queries for base, evasion and defense. Evasion reuses base when both incoming style and stance match. Defense reuses evasion when the incoming element matches the subject's explicit element. The resolver uses that explicit element alone, even on a multi-element weapon. Only local filters change, preserving stance bonuses and character conditions.
- Across both sides this saves four calls when all three fields match, two when only one of those two checks passes, and zero when both fail. An active spell saves one more call because the base context already includes its resolved ID and element. Rune-specific costs and imbuements keep their own queries.
- Damage types, targeted combat stats and effects already use unique IDs. The damage scan now borrows each side's base aggregate for its own type, eliminating two full provenance clones. Other damage types still query separately. No results survive the snapshot.

The seeded synthetic test compares both sides with the original separate queries across matching and differing styles, stances and elements. It checks full aggregate equality for reused cases, conditional evasion and damage bonuses, and query counts. No route timing or personal save was used.
