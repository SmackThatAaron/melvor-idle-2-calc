import { createContext, useContext } from "react";
import { Route } from "lucide-react";
import type { PlannerGoal } from "../../lib/planner";
import { MAX_LIVE_SKILL_LEVEL } from "../../lib/types";
import type { CalcMode, ChainTarget, PlayerProfile } from "../../lib/types";

export const PlannerNavigation = createContext<
  ((goal: PlannerGoal) => void) | null
>(null);
export function PlannerLink({
  goal,
  text = "Compare routes",
}: {
  goal: PlannerGoal | null;
  text?: string;
}) {
  const open = useContext(PlannerNavigation);
  if (!open || !goal) return null;
  return (
    <button type="button" className="route-link" onClick={() => open(goal)}>
      <Route size={15} aria-hidden="true" /> {text}
    </button>
  );
}
export function calculatorGoal(
  profile: PlayerProfile,
  target: ChainTarget | null,
  skill: string | null,
  mode: CalcMode,
  productIds: string[] = [],
): PlannerGoal | null {
  if (
    target &&
    ("SkillAction" in target || "Passive" in target) &&
    productIds.length === 1 &&
    typeof mode === "object" &&
    "TargetQuantity" in mode
  ) {
    return {
      Item: {
        item_id: productIds[0],
        quantity: mode.TargetQuantity,
        final_bank: false,
      },
    };
  }
  if (target && "Combat" in target)
    return { Combat: { target: target.Combat } };
  if (
    target &&
    "Item" in target &&
    !(typeof mode === "object" && "TargetLevel" in mode)
  ) {
    return {
      Item: {
        item_id: target.Item.item_id,
        quantity:
          typeof mode === "object" && "TargetQuantity" in mode
            ? mode.TargetQuantity
            : 1,
        final_bank: false,
      },
    };
  }
  const level =
    typeof mode === "object" && "TargetLevel" in mode ? mode.TargetLevel : null;
  const sid = level?.skill_id ?? skill;
  if (!sid || sid === "MelvorBase:Combat" || !(sid in profile.skills)) return null;
  const current = profile.skills[sid]?.level ?? 1;
  const targetLevel = level?.target_level ?? current + 1;
  if (current >= MAX_LIVE_SKILL_LEVEL || targetLevel > MAX_LIVE_SKILL_LEVEL) return null;
  return {
    Level: {
      skill_id: sid,
      level: targetLevel,
      pin: target && ("SkillAction" in target || "Passive" in target) ? target : null,
    },
  };
}
