// Tide transition: each item fills in from its bottom behind a rolling wavy
// water line and floats up with it, lowest items first. Hiding runs it
// backwards, so the tide ebbs down and the items sink away top first.
HD.layout({
  ...HD.layouts.scoreboard,
  intro(tl) {
    const items = $(".anim_container_inner > *, body > .logo")
      .get()
      // Chip rows and empty wrappers go chip by chip
      .flatMap((el) => (el.offsetHeight && !el.matches(".chips") ? [el] : [...el.children]))
      .filter((el) => el.offsetWidth && el.offsetHeight)
      .sort((a, b) => b.getBoundingClientRect().bottom - a.getBoundingClientRect().bottom);

    items.forEach((el, i) => {
      const [w, h, pad, wave] = [el.offsetWidth, el.offsetHeight, 24, { p: 0 }];
      const amp = Math.min(16, h * 0.35);
      // Clips the item below the water line: two sines drifting apart for a rolling swell
      const clip = () => {
        if (wave.p >= 1) return gsap.set(el, { clipPath: "none" });
        const level = h + pad + amp - (h + 2 * (pad + amp)) * wave.p;
        const pts = [];
        for (let x = -pad; x <= w + pad; x += 12) {
          const y = level + amp * (0.65 * Math.sin(x / 45 + wave.p * 8) + 0.35 * Math.sin(x / 20 - wave.p * 12));
          pts.push(`${x}px ${y.toFixed(1)}px`);
        }
        gsap.set(el, { clipPath: `polygon(${pts}, ${w + pad}px ${h + pad}px, ${-pad}px ${h + pad}px)` });
      };
      tl.to(wave, { p: 1, duration: 1.4, ease: "power1.inOut", onUpdate: clip }, i * 0.12);
      tl.from(el, { y: 24, duration: 1.4, ease: "back.out(1.6)" }, i * 0.12);
      clip();
    });
  },
});
