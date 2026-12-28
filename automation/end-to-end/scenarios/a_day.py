"""A day of use in a few minutes: one desktop stays open while everything is done with it in a random order. The picture is judged after every step, and at the end the memory. --seed and --steps give other and longer days"""

from day import Day
from day_new import NewDay

# What may be left over at the end beyond the first look, which is taken once everything was used a little. A virtual microphone takes 16 files, and stays
LIMITS = {"memory": (80, "MB"), "graphics memory": (110, "MB"), "files": (20, ""), "threads": (10, ""), "processor": (8, " %")}


def run(rig):
    day = (NewDay if rig.args.kind == "new" else Day)(rig, rig.args.seed, phone=not rig.args.no_phone, home=rig.args.home, kind=rig.args.kind)
    day.begin()
    try:
        day.use(seconds=None if rig.args.steps else 200, steps=rig.args.steps or 1000)
        after = day.rest()
        # Memory is given back some seconds after the last stream ends
        if day.before_of == day.started and after["memory"] - day.before["memory"] > LIMITS["memory"][0]:
            after = day.rest()
        before = day.before if day.before_of == day.started and day.more_cameras() <= day.before_with else after  # the last start or set of cameras may not have seen enough use to compare
    finally:
        day.end()
    rig.notes.append(f"{day.at} steps, " + ", ".join(f"{what} {before[what]:.0f} to {now:.0f}{LIMITS[what][1]}" for what, now in after.items()))
    slack = 60 if day.at < 60 else 0  # MB: a short day hasn't used everything once when it's first looked at
    day.found += [f"{what} went from {before[what]:.0f} to {now:.0f}{LIMITS[what][1]}" for what, now in after.items() if now - before[what] > LIMITS[what][0] + (slack if what == "memory" else 0)]
    day.found += day.growth()
    if day.found:
        raise rig.failed(f"{len(day.found)} things went wrong, see day/found.txt: {'; '.join(day.found[:4])}")
