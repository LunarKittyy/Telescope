// The "page not found" scene is the space scene from the old home page, parked at its ringed planet. space.js reads its place
// on the trip from this object. The camera arrives slowly and then drifts a little. Without WebGL or with reduced motion the
// still picture stays.
(() => {
  const trip = window.telescopeJourney = { p: 4.8, stops: 8 };
  const start = performance.now();
  const move = now => {
    const t = (now - start) / 1000, k = Math.min(1, t / 7), ease = 1 - (1 - k) ** 3;
    trip.p = 4.8 + 0.2 * ease + 0.012 * Math.sin(t * 0.12) * ease;
    if (!document.body.classList.contains("static")) requestAnimationFrame(move);
  };
  addEventListener("load", () => requestAnimationFrame(move));
})();
