// recent_sets_framed's companion: the two players' head-to-head broken down
// (score.N.recent_sets.h2h). The header has their characters on the
// scoreboard behind them and the games each won in that matchup; under it,
// each side's characters, the record and clutch stats, and the stages
const name = (slot) => (Object.values(slot.character)[0] || {}).name;
const codename = (slot) => (Object.values(slot.character)[0] || {}).codename;
const pct = (won, of) => (of ? Math.round((won / of) * 100) : 0);
const lit = (a, b) => (a > b ? "lead" : "");
const ring = () => HD.html`<div class="lds-ring"><div></div><div></div><div></div><div></div></div>`;

const usage = (list, n) => HD.html`
  <div class="usage usage_${n}">
    <div class="section_title">CHARACTERS</div>
    ${list.slice(0, 4).map(
      (u, i) => HD.html`
        <div class="use use_${i}">
          <div class="icon"></div>
          <div><div>${name(u)}</div><div class="set_subtext">${u.games} GAMES · ${pct(u.won, u.games)}% WON</div></div>
        </div>`,
    )}
  </div>`;

const stat = (label, [a, b]) => HD.html`
  <div class="stat"><span class="${lit(a, b)}">${a}</span><span class="label">${label}</span><span class="${lit(b, a)}">${b}</span></div>`;

const form = (winners) => {
  const side = (n) => winners.map((w) => HD.html`<i class="${w == n ? "lead" : ""}">${w == n ? "W" : "L"}</i>`);
  return HD.html`<div class="stat form"><span>${side(0)}</span><span class="label">LAST ${winners.length}</span><span>${side(1)}</span></div>`;
};

const stage = ({ stage, games: [a, b] }) => HD.html`
  <div class="stage_chip" style="${stage.path ? `--icon: url('${HD.asset(stage.path)}')` : ""}">
    <div class="stage_name">${stage.name}</div>
    <div class="stage_record"><span class="${lit(a, b)}">${a}</span> – <span class="${lit(b, a)}">${b}</span></div>
  </div>`;

const breakdown = (h2h) => HD.html`
  <div class="section_header">LIFETIME BREAKDOWN</div>
  <div class="middle">
    ${usage(h2h.usage[0], 1)}
    <div class="stats">
      ${stat("SETS", h2h.sets)} ${stat("GAMES", h2h.games)} ${stat("GAME 1", h2h.game1)}
      ${stat("DECIDERS", h2h.deciders)} ${stat("COMEBACKS", h2h.comebacks)}
      ${stat("REVERSE SWEEPS", h2h.reverse_sweeps)} ${form(h2h.form)}
    </div>
    ${usage(h2h.usage[1], 2)}
  </div>
  ${
    h2h.stages.length > 0 &&
    HD.html`<div class="stages"><div class="section_title">STAGES</div><div class="stage_list">${h2h.stages.slice(0, 6).map(stage)}</div></div>`
  }`;

HD.layout({
  subscribe: ["score", "game", "tournamentInfo", "commentary"],
  intro(tl) {
    tl.from(".frame", { autoAlpha: 0 }).from(".breakdown > *", { autoAlpha: 0, y: 20, stagger: 0.08 }, "<0.2");
  },

  update(s) {
    for (const { n, player } of s.teams) {
      HD.set(`.player_${n} .sponsor`, player.team);
      HD.set(`.player_${n} .name`, player.name);
    }

    // Their characters on the scoreboard, big behind them
    for (const { n } of s.teams) s.characters(`.hero_${n}`, { source: ["score", s.n, "team", String(n)] });

    const recent = s.score.recent_sets || {};
    const loading = recent.state === "loading";
    const h2h = loading ? null : recent.h2h;
    HD.build(".breakdown", [loading, h2h], () =>
      loading ? ring() : h2h ? breakdown(h2h) : HD.html`<div class="empty">No sets found</div>`,
    );

    // The games each won in the matchup on the scoreboard, hidden when
    // they never played it
    const playing = s.teams.map(({ player }) => _.get(player, "character.1.codename"));
    const m = ((h2h && h2h.matchups) || []).find((x) => codename(x.p1) === playing[0] && codename(x.p2) === playing[1]);
    [0, 1].forEach((side) => {
      const box = $(`.player_${side + 1} .matchup`);
      box.toggleClass("hidden", !m);
      if (!m) return;
      const [won, lost] = side ? [...m.games].reverse() : m.games;
      box
        .text(won)
        .toggleClass("won", won >= lost)
        .toggleClass("lost", won < lost);
    });
    if (!h2h) return;

    const source = ["score", s.n, "recent_sets", "h2h"];
    h2h.usage.forEach((list, side) =>
      list.slice(0, 4).forEach((_u, j) =>
        s.characters(`.usage_${side + 1} .use_${j} .icon`, {
          source: [...source, "usage", side, j],
          asset_key: "base_files/icon",
          scale_fill_x: true,
          scale_fill_y: true,
          custom_zoom: 1,
        }),
      ),
    );
  },
});
