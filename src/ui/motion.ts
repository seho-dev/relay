import { LayoutAnimation, reduceMotion } from "nsh";

export const MOTION = {
  instant: 120,
  fast: 180,
  base: 240,
  slow: 360,
} as const;

export function animateNextLayout(duration: number = MOTION.base) {
  if (reduceMotion()) return;
  LayoutAnimation.configureNext(
    LayoutAnimation.create(duration, "easeOut", "opacity"),
  );
}
