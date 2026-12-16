import { $, api, lastPart, onSubmit } from "./common.js";

// A button, because programs that preview links would use the code up.
onSubmit($("code"), async () => {
  await api("sign-in", { code: lastPart() });
  location.href = "/me";
});
