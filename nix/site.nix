# The pages. Each one's foot shows the path in the store that the page is
# served from, which only the build can know.
{ pkgs }:
pkgs.runCommand "potluck-site" { nativeBuildInputs = [ pkgs.nodejs ]; } ''
  node --test ${../site}/tests/*.test.js
  cp -r ${../site} $out
  chmod -R u+w $out
  rm -r $out/tests
  substituteInPlace $out/*.html --subst-var out
''
