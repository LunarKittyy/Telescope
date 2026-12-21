// One seekable page per shot: CFG (set by the shot's own html) says which photo and how; seek(t) draws the frame at t
const CFG = window.CFG, DURATION = CFG.L;
const photo = makePhoto(CFG.photo);
document.getElementById("stage").appendChild(photo);
window.seek = t => photo.show({ t, loop: DURATION, view: CFG.view });
photo.querySelector("img").decode().then(() => { seek(0); window.READY = true; });
