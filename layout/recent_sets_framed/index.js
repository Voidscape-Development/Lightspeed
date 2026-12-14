// recent_sets_full in a full-screen frame: the two players over their last
// sets against each other (up to 5), winner's score lit in the accent color
const DATE = { month: "short", day: "2-digit", year: "numeric" };

const score = (set, side) =>
  HD.html`<div class="score ${set.winner == side ? "won" : "lost"}">${set.score[side]}</div>`;

const setRow = (set, i) => HD.html`
  <div class="set_container set_${i}">
    ${score(set, 0)}
    <div class="p1_char"></div>
    <div class="set_col col_1">
      <div class="set_text">${set.online && HD.html`<div class="wifi_icon"></div>`}${set.tournament}</div>
      <div class="set_subtext">${new Date(set.timestamp * 1000).toLocaleDateString("en-US", DATE)}</div>
    </div>
    <div class="set_col col_2">
      <div class="set_text">${set.event} - ${set.phase_id}${set.phase_name}</div>
      <div class="set_subtext">${set.round}</div>
    </div>
    <div class="p2_char"></div>
    ${score(set, 1)}
  </div>`;

HD.layout({
  subscribe: ["score", "game", "tournamentInfo", "commentary"],
  intro(tl) {
    tl.from(".frame", { autoAlpha: 0 }).from(".set_container", { autoAlpha: 0, y: 20, stagger: 0.08 }, "<0.2");
  },

  update(s) {
    for (const { n, player } of s.teams) {
      HD.set(`.player_${n} .sponsor`, player.team);
      HD.set(`.player_${n} .name`, player.name);
    }

    const recent = s.score.recent_sets || {};
    const sets = (recent.sets || []).slice(0, 5);
    const loading = recent.state === "loading";
    HD.build(".recent_sets_content", [loading, sets], () =>
      loading
        ? HD.html`<div class="lds-ring"><div></div><div></div><div></div><div></div></div>`
        : sets.length
          ? sets.map(setRow)
          : HD.html`<div class="empty">No sets found</div>`,
    );
    if (loading) return;
    sets.forEach((_set, i) => {
      for (const side of ["p1_char", "p2_char"]) {
        s.characters(`.set_${i} .${side}`, { source: ["score", s.n, "recent_sets", "sets", i, side] });
      }
    });
  },
});
