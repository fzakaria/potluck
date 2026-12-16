// The mock-up's data, in the shape the coordinator could send it.
const EXAMPLE = {
  // CPU hours of the last seven days, builds on one's own machines left
  // out. `credit` is after the decay, so it is not the difference.
  members: [
    { name: "juniper", colour: "leek", brought: 412, ate: 96, credit: 241 },
    { name: "moss", colour: "plum", brought: 188, ate: 61, credit: 97 },
    { name: "farid", colour: "tomato", brought: 140, ate: 158, credit: 12 },
    { name: "wren", colour: "mustard", brought: 9, ate: 14, credit: -3 },
    { name: "otter", colour: "sky", brought: 22, ate: 203, credit: -132 },
  ],
  machines: [
    {
      name: "leviathan",
      owner: "farid",
      system: "x86_64-linux",
      cores: 256,
      building: "openssl-3.6.1",
    },
    {
      name: "greenhouse",
      owner: "juniper",
      system: "x86_64-linux",
      cores: 64,
      building: "perl-5.42.0",
    },
    { name: "peat", owner: "moss", system: "aarch64-linux", cores: 32, building: null },
    {
      name: "x1-carbon",
      owner: "otter",
      system: "x86_64-linux",
      cores: 12,
      building: "pcre2-10.47",
    },
    {
      name: "wren's phone",
      owner: "wren",
      system: "aarch64-linux",
      cores: 2,
      tab: true,
      building: "git-manpages",
    },
    {
      name: "juniper's tab",
      owner: "juniper",
      system: "aarch64-linux",
      cores: 2,
      tab: true,
      building: null,
    },
  ],
  graph: {
    owner: "otter",
    root: "git-2.53.0",
    nodes: [
      { id: "zlib", state: "done", by: "peat" },
      { id: "expat", state: "done", by: "x1-carbon" },
      { id: "perl", state: "building", by: "greenhouse", progress: 0.4 },
      { id: "pcre2", state: "building", by: "x1-carbon", progress: 0.7 },
      { id: "openssl", state: "building", by: "leviathan", progress: 0.55 },
      { id: "git-manpages", state: "building", by: "wren's phone", progress: 0.25 },
      { id: "curl", state: "waiting", needs: ["zlib", "openssl"] },
      { id: "perl-cgi", state: "waiting", needs: ["perl"] },
      {
        id: "git",
        state: "waiting",
        needs: ["curl", "expat", "pcre2", "perl-cgi", "git-manpages"],
      },
    ],
  },
  queue: [
    { member: "juniper", wants: "rustc-1.95.0", why: "credit 241" },
    { member: "moss", wants: "linux-7.3.8", why: "credit 97, waiting for kvm" },
    { member: "otter", wants: "curl-8.19.0", why: "credit -132" },
  ],
};
