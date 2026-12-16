# The pages. Each one's foot shows the path in the store that the page is
# served from, which only the build can know.
{ pkgs, tab }:
let
  # The name changes when the files do, so browsers can keep them.
  assets = "/assets/${builtins.substring 11 32 "${tab}"}";
in
pkgs.runCommand "potluck-site" { } ''
  cp -r ${../site} $out
  chmod -R u+w $out
  substituteInPlace $out/*.html --subst-var out
  substituteInPlace $out/tab.js --subst-var-by assets ${assets}

  mkdir $out/assets
  ln -s ${tab} $out${assets}
''
