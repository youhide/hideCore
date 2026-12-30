// hideCore website: a little motion, and the stars.
const REPO = "youhide/hideCore";

const nav = document.querySelector(".nav");
const onScroll = () => nav.classList.toggle("scrolled", scrollY > 12);
addEventListener("scroll", onScroll, { passive: true });
onScroll();

// Fade sections in as they arrive.
const observer = new IntersectionObserver(
  (entries) => entries.forEach((e) => e.isIntersecting && (e.target.classList.add("in"), observer.unobserve(e.target))),
  { rootMargin: "0px 0px -8% 0px" },
);
document.querySelectorAll(".reveal").forEach((el) => observer.observe(el));

// The hero window straightens up as you scroll to it.
const tilt = document.querySelector("[data-tilt] .window");
if (tilt && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
  const update = () => {
    const t = Math.min(1, scrollY / 420);
    tilt.style.transform = `rotateX(${14 * (1 - t)}deg) scale(${0.96 + 0.04 * t})`;
  };
  addEventListener("scroll", update, { passive: true });
  update();
}

// A look at each section of the app. The arrows move between the tabs.
const tour = document.querySelector("[data-tour]");
if (tour) {
  const tabs = [...tour.querySelectorAll("[role=tab]")];
  const picture = tour.querySelector("img");
  const choose = (tab) => {
    tabs.forEach((one) => {
      one.setAttribute("aria-selected", one === tab);
      one.tabIndex = one === tab ? 0 : -1;
    });
    picture.src = `assets/${tab.dataset.shot}.webp`;
    picture.alt = tab.dataset.alt;
    tour.querySelector("[role=tabpanel]").setAttribute("aria-labelledby", tab.id);
  };
  tabs.forEach((tab, index) => {
    tab.addEventListener("click", () => choose(tab));
    tab.addEventListener("keydown", (e) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (!step) return;
      e.preventDefault();
      const next = tabs[(index + step + tabs.length) % tabs.length];
      choose(next);
      next.focus();
    });
  });
  // The others are ready before they are asked for.
  addEventListener("load", () => tabs.forEach((tab) => (new Image().src = `assets/${tab.dataset.shot}.webp`)));
}

// A light that follows the pointer over the feature cards.
document.querySelectorAll(".card").forEach((card) =>
  card.addEventListener("pointermove", (e) => {
    const r = card.getBoundingClientRect();
    card.style.setProperty("--mx", `${e.clientX - r.left}px`);
    card.style.setProperty("--my", `${e.clientY - r.top}px`);
  }),
);

// The main button downloads for the system that asks. A phone gets the section, and so
// does an iPad, which says it is a Mac.
const system = (navigator.userAgentData?.platform || navigator.platform).toLowerCase();
const phone = /iphone|ipad|android/i.test(navigator.userAgent) || (system.includes("mac") && navigator.maxTouchPoints > 1);
const os = phone ? null : system.includes("mac") ? "mac" : system.includes("win") ? "win" : system.includes("linux") ? "linux" : null;
const mine = document.querySelector(`.dl[data-os="${os}"]`);
if (mine) {
  mine.classList.add("mine");
  document.querySelector("[data-primary-label]").textContent = `Download for ${mine.querySelector("h3").textContent}`;
  document.querySelector("[data-primary-download]").href = mine.href;
}

// Which version that is, when GitHub answers.
fetch(`https://api.github.com/repos/${REPO}/releases/latest`)
  .then((r) => (r.ok ? r.json() : Promise.reject()))
  .then((release) => {
    document.querySelector("[data-release-label]").textContent = `hideCore ${release.tag_name.replace(/^v/, "")} is out`;
    document.querySelector("[data-release-pill]").href = release.html_url;
  })
  .catch(() => {});

// How many stars, when GitHub answers.
fetch(`https://api.github.com/repos/${REPO}`)
  .then((r) => (r.ok ? r.json() : Promise.reject()))
  .then((repo) => {
    if (!repo.stargazers_count) return;
    const el = document.querySelector("[data-stars]");
    el.textContent = `★ ${repo.stargazers_count.toLocaleString()}`;
    el.hidden = false;
  })
  .catch(() => {});
