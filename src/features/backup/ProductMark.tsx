/** The two recorder levels that stand for the product. */
export function ProductMark() {
  return (
    <div
      className="flex size-8 shrink-0 items-end justify-center gap-[3px] rounded-lg border bg-card p-[7px]"
      aria-hidden="true"
    >
      <span className="h-3/5 w-1.5 rounded-full bg-primary" />
      <span className="h-full w-1.5 rounded-full bg-success" />
    </div>
  );
}
