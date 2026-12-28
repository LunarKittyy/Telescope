"""The day's work on looks: layouts put together with the mouse in the editor of One picture, and presets in their window."""

import time

from hand import Hand
from lab import Trouble, wait

EDITOR = (1500, 1000)  # the window while the mouse is used: all of it on the screen
NEW_NAMES = ["My own", "Side", "At the desk", "Three up", "For calls", "x", "Zoom 2"]
SMALLEST = 0.2  # of the picture's width: smaller, and the test cameras' clocks can't be read


class Picture:
    """Steps of Day. saved: every layout's tiles as (source, x, y, width, height), back to front. now: the tiles that are out, which edits change before anything is saved."""

    def open_picture(self, layouts: dict) -> None:
        self.saved_layouts, self.now, self.its_hand = {name: list(tiles) for name, tiles in layouts.items()}, [], None
        self.presets = {}

    @property
    def hand(self) -> Hand:
        self.its_hand = self.its_hand or Hand()
        return self.its_hand

    # With the mouse

    def place_of(self, name: str, at: int = -1) -> tuple:
        """Where something in the window is on the screen, (x, y, width, height). The window is at the screen's top left."""
        from gi.repository import Atspi
        # The tree is read piece by piece, and a part that changes just then can be missing from it
        until = time.monotonic() + 5
        while True:
            nodes = self.desktop.nodes()
            found = [n for role, its, n in nodes if (its.startswith(name[:-1]) if name.endswith("*") else its == name) and role not in ("label", "panel")]
            frames = [n for role, _, n in nodes if role == "frame"]
            if found and frames and (boxes := self.desktop.still_there(lambda: [n.get_extents(Atspi.CoordType.WINDOW) for n in (frames[0], found[at])])):
                frame, box = boxes
                return box.x, box.y + EDITOR[1] - frame.height, box.width, box.height
            if time.monotonic() > until:
                raise Trouble(f"there's no '{name}' on the desktop")
            time.sleep(0.2)

    def click_on(self, name: str, at: int = -1) -> None:
        x, y, w, h = self.place_of(name, at)
        self.hand.click(x + w / 2, y + h / 2)

    def write(self, box: str, text: str) -> None:
        """Types into a text box, in place of what was there."""
        self.click_on(box)
        self.hand.press("ctrl", "a")
        self.hand.type(text)
        time.sleep(0.2)

    def small(self) -> None:
        """The window as it fits on the screen, where the mouse can reach it."""
        self.rig.lab.size_window("Telescope (dev)", *EDITOR)
        time.sleep(0.6)

    # One picture

    def by_hand(self) -> str:
        """Moves, sizes, hides and swaps tiles while the picture is out, then saves that or not."""
        self.small()
        done = []
        try:
            self.desktop.click("Cameras")
            self.desktop.click("Edit picture")
            wait("The editor of One picture", lambda: self.desktop.can_press("Save as new"), 5)
            time.sleep(0.8)
            self.new = False
            if self.desktop.can_press("Show on Telescope"):
                self.back_to_saved()  # what a step that failed left unfinished is still in here
            for _ in range(self.dice.choice([1, 2, 3])):
                edits = [self.drag_tile, self.drag_tile, self.size_tile, self.size_tile, self.nudge_tile, self.start_from] + ([self.swap_tiles, self.restack, self.eye] * (len(self.now) > 1))
                done.append(self.dice.choice(edits)())
                time.sleep(0.8)
                if problem := self.settled(6):
                    raise Trouble(f"{problem} after {', '.join(done)}")
            ends = [self.keep, self.keep_as_new, self.keep_as_new, self.leave, self.drop, self.drop_and_undo]
            if self.new:
                ends = [self.back_to_saved] + [self.keep_as_new] * any(n not in self.saved_layouts for n in NEW_NAMES)
            done.append(self.dice.choice(ends)())
            if problem := self.settled(6):
                raise Trouble(f"{problem} after {', '.join(done)}")
        except Trouble:
            self.keep_screen("editor")
            raise
        finally:
            self.hand.press("escape")
            time.sleep(0.4)
            self.done_if_up()
            self.tall()
        return ", ".join(done)

    def done_if_up(self) -> None:
        """Shuts the Cameras window. It may go by itself between being seen and being pressed, after an Escape a busy computer was slow with."""
        until = time.monotonic() + 10
        while self.desktop.can_press("Done") and time.monotonic() < until:
            self.desktop.still_there(lambda: [button.do_action(0) for button in self.desktop._buttons("Done")[-1:]])
            time.sleep(0.5)

    def settled(self, seconds: float) -> str:
        """What stays wrong with the pictures while the editor is up."""
        until = time.monotonic() + seconds
        while (problem := self.wrong(window=False)) and time.monotonic() < until:
            time.sleep(0.2)
        return problem

    def stage(self) -> tuple:
        return self.place_of("Picture preview")

    def on_stage(self, x: float, y: float) -> tuple:
        left, top, w, h = self.stage()
        return left + x * w, top + y * h

    def pick_tile(self) -> tuple:
        """One that can be got hold of, as (index, a point in it that no other covers)."""
        choices = []
        for i, (_, x, y, w, h) in enumerate(self.now):
            for a, b in ((0.5, 0.5), (0.3, 0.3), (0.7, 0.3), (0.3, 0.7), (0.7, 0.7)):
                px, py = x + a * w, y + b * h
                if 0.02 < px < 0.98 and 0.02 < py < 0.98 and not any(l - 0.03 < px < l + a2 + 0.03 and t - 0.03 < py < t + b2 + 0.03 for _, l, t, a2, b2 in self.now[i + 1:]):
                    choices.append((i, px, py))
                    break
        return self.dice.choice(choices)

    def drag_tile(self) -> str:
        i, px, py = self.pick_tile()
        source, x, y, w, h = self.now[i]
        to = (self.dice.uniform(0, 1 - w), self.dice.uniform(0, 1 - h)) if w < 1 else (x, y)
        dx, dy = to[0] - x, to[1] - y
        # Ctrl holds back the snapping to edges. The first click only picks the tile
        self.hand.click(*self.on_stage(px, py))
        self.hand.drag(self.on_stage(px, py), self.on_stage(px + dx, py + dy), held=("ctrl",))
        self.now[i] = (source, x + dx, y + dy, w, h)
        return f"{source} moved"

    def nudge_tile(self) -> str:
        i, px, py = self.pick_tile()
        source, x, y, w, h = self.now[i]
        self.hand.click(*self.on_stage(px, py))
        steps, right = self.dice.choice([3, 9]), x + w < 0.9
        across = self.desktop.camera.since(time.monotonic() - 2)[-1][1][0]  # a step is 10 pixels of the picture that goes out
        for _ in range(steps):
            self.hand.press("shift", "right" if right else "left")
        self.now[i] = (source, x + steps * 10 / across * (1 if right else -1) if right or x > 0.1 else x, y, w, h)
        if not right and x <= 0.1:
            self.now[i] = (source, *self.boxes()[source][:2], w, h)
        return f"{source} nudged"

    def size_tile(self) -> str:
        """By its lower right corner, which keeps its shape."""
        i, px, py = self.pick_tile()
        source, x, y, w, h = self.now[i]
        to = self.dice.uniform(SMALLEST, min(1 - x, (1 - y) / h * w, 0.9))
        self.hand.click(*self.on_stage(px, py))
        time.sleep(0.3)
        self.hand.drag(self.on_stage(x + w, y + h), self.on_stage(x + to, y + h * to / w), held=("ctrl",))
        self.now[i] = (source, x, y, to, h * to / w)
        return f"{source} {to / w:.1f} times the size"

    def whose_id(self, id: str) -> str:
        return next(source for source, its in self.ids.items() if its == id)

    def boxes(self) -> dict:
        """(x, y, width, height) of each tile that is out, as the app has it."""
        time.sleep(1.5)  # it's saved a moment after the change
        return {self.whose_id(t["source_id"]): (t["x"], t["y"], t["w"], t["h"]) for t in self.saved("composite")["layout"]["tiles"]}

    def start_from(self) -> str:
        how = self.dice.choice(["Side by side", "Big and small", "Grid"])
        self.desktop.click(how)
        self.new = self.shows_it() or self.new
        self.now = [(source, *box) for source, box in self.boxes().items()]
        return how

    def shows_it(self) -> bool:
        """What was begun in the editor goes out, unless it does already."""
        time.sleep(0.5)
        if there := self.desktop.can_press("Show on Telescope"):
            self.desktop.click("Show on Telescope")
        return there

    def back_to_saved(self) -> str:
        """Leaves an arrangement that has no name for the layout from before."""
        self.click_on(f"{self.layout}*")
        self.shows_it()
        self.now = list(self.saved_layouts[self.layout])
        return f"back to {self.layout}"

    def row_of(self, source: str) -> int:
        """A source's row in the list of streams, counted from the end like click_on does."""
        rows = [name for role, name, _ in self.desktop.nodes() if role == "list item" and re_name(name) in (self.shown_name(source), *self.names.values(), "sdk")]
        return next(i for i, name in enumerate(rows) if re_name(name) == self.shown_name(source)) - len(rows)

    def picked(self, button: str) -> int:
        """Clicks one tile and scrolls down to its settings, which are at the end of a long column."""
        for _ in range(3):
            i, px, py = self.pick_tile()
            self.hand.click(*self.on_stage(px, py))
            time.sleep(0.4)
            self.to_settings(40)
            if self.desktop.can_press(button):
                return i
        raise Trouble(f"a click on a tile doesn't bring up {button}")

    def to_settings(self, notches: int) -> None:
        """Turns the wheel over the column with the layouts, the streams and the settings of a tile."""
        x, y, w, h = self.place_of("Done")
        self.hand.move(x + w / 2, y - 60)
        self.hand.scroll(notches)
        time.sleep(0.5)

    def swap_tiles(self) -> str:
        i = self.picked("Trade places with")
        j = self.dice.choice([n for n in range(len(self.now)) if n != i])
        self.desktop.click_in_list("Trade places with", f"{self.shown_name(self.now[j][0])}*")
        self.to_settings(-40)
        a, b = self.now[i], self.now[j]
        self.now[i], self.now[j] = (b[0], *a[1:]), (a[0], *b[1:])
        return f"{a[0]} and {b[0]} swapped"

    def restack(self) -> str:
        i = self.picked("Trade places with")
        up = i < len(self.now) - 1
        self.desktop.click("Bring forward" if up else "Send back", 5)
        self.to_settings(-40)
        j = i + 1 if up else i - 1
        self.now[i], self.now[j] = self.now[j], self.now[i]
        return f"{self.now[j][0]} {'up' if up else 'down'} a layer"

    def eye(self) -> str:
        """Hides a stream, whose tile waits for it until the window closes, and maybe shows it again."""
        i = self.dice.randrange(len(self.now))
        tile, back = self.now[i], len(self.now) < 3 or self.dice.random() < 0.6
        self.click_on("In the picture", self.row_of(tile[0]))
        self.now.pop(i)
        time.sleep(1)
        if problem := self.settled(6) if len(self.now) > 1 else "":
            raise Trouble(f"{problem} with {tile[0]} hidden")
        if back:
            self.click_on("In the picture", self.row_of(tile[0]))
            self.now.insert(i, tile)
        return f"{tile[0]} hidden{' and shown' if back else ''}"

    def keep(self) -> str:
        if self.desktop.can_press("Update"):
            self.desktop.click("Update")
        self.saved_layouts[self.layout] = list(self.now)
        return "updated"

    def keep_as_new(self) -> str:
        names = [n for n in NEW_NAMES if n not in self.saved_layouts]
        if not names:
            return self.forget_layout()
        name = self.dice.choice(names)
        self.desktop.click("Save as new")
        time.sleep(0.4)
        self.write(next(name for role, name, _ in reversed(self.desktop.nodes()) if role == "entry"), name)
        self.desktop.click("Save")
        self.layout, self.saved_layouts[name] = name, list(self.now)
        wait(f"The layout {name} in the list", lambda: any(t.startswith(name) for t in self.desktop.texts()), 5)
        return f"saved as {name}"

    def leave(self) -> str:
        return "left"

    def drop(self) -> str:
        """Clicking the layout again drops what wasn't saved."""
        self.click_on(f"{self.layout}, On now*")
        self.now = list(self.saved_layouts[self.layout])
        return "dropped"

    def drop_and_undo(self) -> str:
        mine = list(self.now)
        if not self.desktop.can_press("Update"):
            return "nothing to drop"
        self.drop()
        time.sleep(0.8)
        self.desktop.click("Undo*")
        self.now = mine
        return "dropped and brought back"

    def forget_layout(self) -> str:
        """Deletes a layout of one's own, and maybe brings it back."""
        name = self.dice.choice([n for n in self.saved_layouts if n in NEW_NAMES and n != self.layout] or [self.layout])
        if name == self.layout:
            return "left"
        self.click_on(f"{name}*")
        time.sleep(0.4)
        self.desktop.click("Delete")
        time.sleep(0.4)
        if self.dice.random() < 0.5:
            self.desktop.click("Undo*")
            time.sleep(0.4)
            self.click_on(f"{self.layout}, On now*")
            return f"{name} deleted and back"
        self.saved_layouts.pop(name)
        return f"{name} deleted"

    # Presets

    def use_preset(self) -> str:
        """Saves how a camera is now, goes back to that later, and renames, copies and deletes in their window."""
        source = self.someone()
        mine = self.presets.setdefault(source, {})
        choices = [self.new_preset] if len(mine) < 4 else []
        if mine:
            choices += [self.apply_preset] * 4 + [self.next_preset, self.edit_presets, self.edit_presets, self.update_preset]
        said = self.dice.choice(choices)(source, mine)
        if (has := self.kept_presets(source)) != list(mine):
            raise Trouble(f"{source} has the presets {has}, not {list(mine)} after {said}")
        return said

    def kept_presets(self, source: str) -> list:
        """Their names as they are saved."""
        time.sleep(1.5)
        return [p["name"] for p in self.config()["devices"].get(self.ids[source], {}).get("plugin_configs", {}).get("presets", {}).get("presets", [])]

    def presets_menu(self) -> None:
        self.small()  # a menu doesn't hold while its button is off the screen
        self.desktop.click("Presets")
        time.sleep(0.3)

    def new_preset(self, source: str, mine: dict) -> str:
        name = self.dice.choice([n for n in ("Talking", "desk", "Night 2", "a", "On stage") if n not in mine])
        self.small()
        try:
            self.presets_menu()
            self.desktop.click("Save as new")
            time.sleep(0.4)
            self.write("Name", name)
            self.desktop.click("Save")
        finally:
            self.tall()
        mine[name] = set(self.changed.get(source, ()))
        return f"{name} saved from {source} with {sorted(mine[name]) or 'nothing on'}"

    def applied(self, source: str, effects: set) -> None:
        self.changed[source] = set(effects)
        if not effects:
            self.changed.pop(source)

    def apply_preset(self, source: str, mine: dict) -> str:
        """From the menu or with a shortcut's action, also while the camera is away."""
        name, how = self.dice.choice(list(mine)), self.dice.choice(["menu", "action", "away"] if source in self.cameras_that_leave() else ["menu", "action"])
        if how == "away":
            self.go_away(source)
            time.sleep(1.5)
        if how == "menu":
            self.presets_menu()
            self.desktop.click(name)
            time.sleep(0.5)
            self.tall()
        else:
            wait("The cards of the camera with the preset", lambda: self._takes("presets.apply", {"name": name}), 5)
        if how == "away":
            time.sleep(1)
            self.come_back(source)
        self.applied(source, mine[name])
        return f"{name} on {source} ({how})"

    def next_preset(self, source: str, mine: dict) -> str:
        said = wait("The next preset", lambda: self.act("presets.cycle"), 5)
        name = next((n for n in mine if said.endswith(n)), None)
        if name is None:
            raise Trouble(f"the next preset said '{said}', and there are {list(mine)}")
        self.applied(source, mine[name])
        return f"{name} next on {source}"

    def update_preset(self, source: str, mine: dict) -> str:
        """The menu's Update puts what was changed since into the preset in use."""
        self.presets_menu()
        name = next((n for n in mine if self.desktop.can_press(f"Update {n}")), None)
        if name:
            self.desktop.click(f"Update {name}")
            mine[name] = set(self.changed.get(source, ()))
        else:
            self.desktop.click("Presets")
        time.sleep(0.5)
        self.tall()
        return f"{name or 'nothing'} updated"

    def edit_presets(self, source: str, mine: dict) -> str:
        """The window: one is renamed, copied or deleted, and that is taken back or not."""
        name, does = self.dice.choice(list(mine)), self.dice.choice(["rename", "copy", "delete", "delete and undo"])
        self.small()
        try:
            self.presets_menu()
            self.desktop.click("Edit presets")
            wait("The window of the presets", lambda: self.desktop.can_press("Copy"), 5)
            self.click_on(f"{name}*", 0)
            time.sleep(0.3)
            if does == "rename":
                new = self.dice.choice([n for n in ("Evening", "Kitchen", "b") if n not in mine] or [name])
                self.desktop.click("Rename")
                time.sleep(0.3)
                self.write("Name", new)
                self.desktop.click("Rename")
                order = [new if n == name else n for n in mine]
                what = {new if n == name else n: effects for n, effects in mine.items()}
                mine.clear()
                mine.update({n: what[n] for n in order})
                name = f"{name} to {new}"
            elif does == "copy":
                self.desktop.click("Copy")
                time.sleep(0.4)
                stem = name.rstrip("0123456789").rstrip() or name
                new = next(f"{stem} {n}" for n in range(2, 99) if f"{stem} {n}" not in mine)
                what = {k: v for n, effects in mine.items() for k, v in ([(n, effects), (new, set(effects))] if n == name else [(n, effects)])}
                mine.clear()
                mine.update(what)
            else:
                self.desktop.click("Delete")
                time.sleep(0.4)
                if does == "delete":
                    mine.pop(name)
                else:
                    self.desktop.click("Undo delete")
            time.sleep(0.4)
            self.desktop.click("Done")
        finally:
            self.tall()
        return f"{does} {name}"


def re_name(row: str) -> str:
    """The stream's name in a row's: "Desk (Streaming), Only here" is Desk."""
    return row.rsplit(" (", 1)[0] if row.rsplit(" (", 1)[-1].split(")")[0] in ("Streaming", "Not streaming", "Not connected", "Off", "Hidden") else row.split(",")[0]
