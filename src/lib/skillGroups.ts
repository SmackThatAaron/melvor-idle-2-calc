import type { SkillSummaryDto } from "./types";

// The catalog supplies the game's sidebar order within each group.
export function skillGroups(skills: SkillSummaryDto[]) {
  const combat: SkillSummaryDto[] = [];
  const passive: SkillSummaryDto[] = [];
  const nonCombat: SkillSummaryDto[] = [];
  for (const skill of skills) {
    if (skill.is_combat) combat.push(skill);
    else if (skill.category === "MelvorBase:Passive" || skill.category === "Passive") {
      passive.push(skill);
    } else nonCombat.push(skill);
  }
  return [
    { label: "Combat", skills: combat },
    { label: "Passive", skills: passive },
    { label: "Non-Combat", skills: nonCombat },
  ].filter((group) => group.skills.length > 0);
}
