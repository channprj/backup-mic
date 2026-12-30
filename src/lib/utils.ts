import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

/** Motion for content that appears in place, so a state change reads as one step. */
export const enter = "animate-in fade-in-0 slide-in-from-bottom-1 duration-200";
