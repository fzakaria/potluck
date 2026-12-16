import { $, api, command, lastPart, onSubmit, install } from "./common.js";

const invite = lastPart();

try {
  const { potluck, members, you } = await api(`invite/${encodeURIComponent(invite)}`);
  const people = members === 1 ? "One person is" : `${members} people are`;
  $("title").textContent = `Come to ${potluck}`;
  $("about").textContent =
    `${people} sharing machines for Nix builds here. ` +
    "Members build in each other's Nix stores, so join people you trust.";

  if (you) {
    document.querySelector(".newcomer").remove();
    document.querySelector("#join button").textContent = `Join as ${you}`;
  }
  $("join").hidden = false;
  $("terminal").hidden = false;
  $("command").append(command(`potluck join ${location.href}`), install());
} catch (error) {
  $("title").textContent = "This invite does not work";
  $("about").textContent = `${error.message}.`;
}

onSubmit($("join"), async ({ member }) => {
  const { slug } = await api("join", { invite, member });
  location.href = `/p/${slug}`;
});
