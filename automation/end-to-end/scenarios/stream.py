"""Streams over the cable: every frame, the right way round, in the right colours"""

from picture import SQUARES


def run(rig):
    rig.pair()
    rig.start()
    rig.on_phone("over USB")
    code = rig.picture()
    if code.mirrored:
        raise AssertionError("the picture is mirrored")
    for name, wanted in SQUARES.items():
        for got, want in zip(code.colours[name], wanted):
            rig.close_to(f"The {name} square's colour", got, want, 45)
    numbers = [s.number for s in rig.seen(2) if s and s.number is not None]
    # The video starts over after its last frame, so one step back is fine
    back = sum(b < a for a, b in zip(numbers, numbers[1:]))
    if back > 1 or len(set(numbers)) < 40:
        raise AssertionError(f"{len(set(numbers))} different frames in 2 s and {back} steps back")
