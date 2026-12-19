// The camera's picture: a photo of a plush shark, which a page can crop, move, blur and expose. Include it as ../common/photo.js; ?pictures=FOLDER_URL/ takes the lens pictures from another folder
(() => {
  const LENS = { wide: "lens-15", main: "lens-23", tele: "lens-85" }, ROOM = { room: "room-23" };
  const here = document.currentScript.src, other = new URLSearchParams(location.search).get("pictures");
  const file = name => new URL(LENS[name] ? `${LENS[name]}.webp` : `${ROOM[name]}.webp`, LENS[name] ? other || new URL("../../../../site/media/pictures/", here) : here).href;
  // a phone in a clamp still moves a little; both ways fit a whole number of times into the loop, so it never jumps
  const sway = (t, loop) => { const a = 2 * Math.PI * t / loop; return [Math.sin(a) * 0.0022 + Math.sin(2 * a + 1) * 0.0008 - 0.0008 * Math.sin(1), Math.sin(2 * a) * 0.0018]; };
  window.makePhoto = name => {
    const box = document.createElement("div"), img = new Image(), warm = document.createElement("div");
    box.className = "feed"; box.style.overflow = "hidden";
    img.src = file(name); img.style.cssText = "position:absolute;left:0;top:0;width:100%;height:100%;transform-origin:0 0";
    warm.style.cssText = "position:absolute;inset:0;mix-blend-mode:soft-light;opacity:0";
    box.append(img, warm);
    // view: [left, top, width] as parts of the photo; blur in parts of the box's width; wb below 0 is bluer, above 0 warmer
    box.show = ({ t = 0, loop = 10, view = [0, 0, 1], blur = 0, filter = "", wb = 0 } = {}) => {
      const [x, y, w] = view, z = 1.008 / w, [dx, dy] = sway(t, loop), bw = box.offsetWidth, bh = box.offsetHeight;
      img.style.transform = `translate(${((-x - 0.004 * w + dx * w) * z * bw).toFixed(3)}px, ${((-y - 0.004 * w + dy * w) * z * bh).toFixed(3)}px) scale(${z.toFixed(5)})`;
      img.style.filter = `${filter} ${blur > 0.00002 ? `blur(${(blur * bw / z).toFixed(3)}px)` : ""}`.trim();
      warm.style.background = wb < 0 ? "#3b7bff" : "#ff8a2a";
      warm.style.opacity = Math.min(1, Math.abs(wb)).toFixed(3);
    };
    return box;
  };
})();
