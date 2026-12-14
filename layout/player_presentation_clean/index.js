// Player presentation (clean): one player's card (name, real name, chips,
// sponsor logo) beside their recent tournament results and their run in
// this bracket. Page option player: 1 or 2
const TOURNAMENTS = 4;
const SETS = 4;

const slashed = (names) =>
  HD.join(
    names.map((n) => HD.html`<span>${n}</span>`),
    HD.html`<span class="slash">/</span>`,
  );

// Rows slide in one after the other from the player's side
// (fromTo, not from: replayed while rows are mid-slide, e.g. when OBS shows the
// source again, from would keep their half-faded state as where they end)
const rowsFrom = () => ({ x: HD.settings.player == 1 ? -60 : 60, autoAlpha: 0 });
const rowsTo = { x: 0, autoAlpha: 1, duration: 0.5, ease: "power3.out", stagger: 0.08 };
// Rows rebuilt once on screen; the intro brings in the first ones
const slideRows = (selector) => HD.shown() && gsap.fromTo(selector, rowsFrom(), rowsTo);

const dotted = (parts) => parts.filter(Boolean).join("  ·  ");

const section = (title, rows) => [HD.html`<div class="title">${title}</div>`, rows];

const resultRow = (_r, i) => HD.html`
  <div class="row result${i + 1}">
    <div class="placement"></div>
    <div class="tournament_logo"></div>
    <div class="tournament_info"><div class="tournament_name"></div><div class="event_name"></div></div>
    <div class="date"></div>
  </div>`;

const setRow = ([, set], i) => {
  const won = set.player_score > set.oponent_score;
  // The winner was seeded lower than the loser
  const [winner, loser] = won ? [set.player_seed, set.oponent_seed] : [set.oponent_seed, set.player_seed];
  const upset = winner && loser && winner > loser;
  return HD.html`
    <div class="row set${i + 1}">
      <div class="result_tag ${won && "winner"}">${won ? "W" : "L"}</div>
      <div class="set_info"><div class="opponent"></div><div class="phase_match"></div></div>
      <div class="player_char"></div>
      <div class="oponent_char"></div>
      ${upset && HD.html`<div class="upset">Upset</div>`}
      <div class="set_score"></div>
    </div>`;
};

HD.layout({
  subscribe: ["score", "game"],
  settings: { player: 1, display_titles: true },

  // The card slides in, the stats panel wipes up, then its titles and rows
  intro(tl) {
    tl.fromTo(
      "main .player",
      { x: HD.settings.player == 1 ? -120 : 120, autoAlpha: 0 },
      { x: 0, autoAlpha: 1, duration: 0.8, ease: "expo.out" },
      0,
    )
      .fromTo(
        ".stats",
        { clipPath: "inset(100% 0% 0% 0%)" },
        { clipPath: "inset(0% 0% 0% 0%)", duration: 0.6, ease: "power3.inOut" },
        0.25,
      )
      .fromTo(".stats .title", { autoAlpha: 0, y: 8 }, { autoAlpha: 1, y: 0, duration: 0.4, stagger: 0.15 }, 0.65)
      .fromTo(".stats .row", rowsFrom(), rowsTo, 0.8);
  },

  update(s) {
    const player = s.settings.player;
    const t = s.teams[player - 1];
    const solo = s.isTeams ? {} : t.player;

    if (s.isTeams) {
      const names = t.players.map((p) => p.name).filter(Boolean);
      const teamName = t.team.teamName && t.team.teamName.trim();
      t.set(".player .name", teamName || slashed(names));
      t.set(".real_name", teamName && teamName !== names.join(" / ") && slashed(names));
    } else {
      t.set(".player .name", HD.html`<span class="sponsor">${solo.team}</span> ${solo.name}`);
      t.set(".real_name", solo.real_name);
    }
    t.set(".sponsor_logo", HD.img(HD.asset(solo.sponsor_logo)));
    t.set(".pronoun", HD.ui.chip("pronoun", solo.pronoun));
    t.set(".twitter", HD.ui.chip("twitter", solo.twitter));
    t.set(".seed", HD.ui.chip("seed", s.isTeams ? t.players[0] && t.players[0].seed : solo.seed, "Seed "));
    t.set(".flagcountry", HD.ui.flag(solo.country, "flagname"));
    t.set(".flagstate", HD.ui.flag(solo.state, "flagname"));
    // bio.txt in the player's folder in user_data/custom_player_export/
    t.set(".custom_bio", HD.custom(solo, "bio", ""));
    HD.teamColors(s);
    if (s.isTeams) return;

    const titles = s.settings.display_titles;
    const results = Object.values(_.get(s.score, ["history_sets", player]) || {}).slice(0, TOURNAMENTS);
    if (HD.build(".results", results, () => section(titles ? "Recent Results" : "", results.map(resultRow)))) {
      slideRows(".results .row");
    }
    results.forEach((r, i) => {
      const row = `.results .result${i + 1}`;
      HD.set(`${row} .tournament_name`, r.tournament_name);
      const spr = r.spr != null && `${r.spr > 0 ? "+" : ""}${r.spr} SPR`;
      HD.set(`${row} .event_name`, dotted([r.event_name, r.seed && `Seed ${r.seed}`, spr]));
      HD.set(
        `${row} .date`,
        r.event_date_month && `${r.event_date_month.slice(0, 3)} ${r.event_date_day}, ${r.event_date_year}`,
      );
      HD.set(
        `${row} .tournament_logo`,
        r.tournament_picture && HD.html`<span style="background-image: url('${r.tournament_picture}')"></span>`,
      );
      HD.set(
        `${row} .placement`,
        HD.html`${r.placement}<span class="ordinal">${HD.ordinal(r.placement)}</span>${r.entrants && HD.html`<span class="entrants">of ${r.entrants}</span>`}`,
      );
    });

    // Their run in this bracket, oldest set first
    const sets = Object.entries(_.get(s.score, ["last_sets", player]) || {})
      .slice(0, SETS)
      .reverse();
    if (HD.build(".sets", sets, () => section(titles ? "Current Run" : "", sets.map(setRow)))) {
      slideRows(".sets .row");
    }
    sets.forEach(([key, set], i) => {
      const row = `.sets .set${i + 1}`;
      const phase = HD.text([set.phase_name, set.phase_id]);
      HD.set(`${row} .phase_match`, dotted([phase, set.round_name, set.oponent_seed && `Seed ${set.oponent_seed}`]));
      HD.set(
        `${row} .opponent`,
        HD.html`<span class="vs">vs</span>${set.oponent_team && HD.html`<span class="sponsor">${set.oponent_team}</span>`} ${set.oponent_name}`,
      );
      HD.set(`${row} .set_score`, `${set.player_score}–${set.oponent_score}`);
      for (const side of ["player_char", "oponent_char"]) {
        s.characters(`${row} .${side}`, { source: ["score", s.n, "last_sets", player, key, side] });
      }
    });
  },
});
